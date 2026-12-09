//! macOS backend: paired devices and the RFCOMM link through `IOBluetooth.framework`.
//!
//! IOBluetooth hands a channel's callbacks to the run loop of the thread that opened it, so every
//! link gets its own thread that opens the channel, writes to it and parks in its run loop.

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use block2::RcBlock;
use crossbeam_channel::{Receiver, Sender, bounded, unbounded};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_core_foundation::{CFRetained, CFRunLoop, CFRunLoopRunResult, kCFRunLoopDefaultMode};
use objc2_foundation::{NSArray, NSObject, NSObjectProtocol, NSString};
use objc2_io_bluetooth::{
    IOBluetoothDevice, IOBluetoothRFCOMMChannel, IOBluetoothRFCOMMChannelDelegate,
    IOBluetoothSDPServiceRecord, IOBluetoothSDPUUID,
};

use crate::discovery::PairedDevice;
use crate::rfcomm::{LinkError, LinkEvent};

/// One-shot snapshot of paired Bluetooth Classic devices. The id is IOBluetooth's own address string.
pub fn paired_devices() -> Result<Vec<PairedDevice>, String> {
    autoreleasepool(|_| {
        let Some(devices) = (unsafe { IOBluetoothDevice::pairedDevices() }) else {
            return Ok(Vec::new());
        };
        Ok(devices
            .iter()
            .filter_map(|d| d.downcast::<IOBluetoothDevice>().ok())
            .filter_map(|d| unsafe {
                let id = d.addressString()?.to_string();
                let address = id.replace('-', ":");
                Some(PairedDevice {
                    // `name` is declared non-null but is nil for a device macOS never resolved
                    name: d
                        .nameOrAddress()
                        .map_or_else(|| address.clone(), |n| n.to_string()),
                    connected: d.isConnected(),
                    address,
                    id,
                })
            })
            .collect())
    })
}

/// What the channel's delegate reports to: the link's event stream, and whether the headset closed it.
struct Sink {
    tx: Sender<LinkEvent>,
    closed: Arc<AtomicBool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "SennheiserControlRfcommDelegate"]
    #[ivars = Sink]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl IOBluetoothRFCOMMChannelDelegate for Delegate {
        #[unsafe(method(rfcommChannelData:data:length:))]
        unsafe fn data(
            &self,
            _channel: Option<&IOBluetoothRFCOMMChannel>,
            data: *mut c_void,
            len: usize,
        ) {
            if !data.is_null() && len > 0 {
                let bytes = unsafe { std::slice::from_raw_parts(data as *const u8, len) };
                let _ = self.ivars().tx.send(LinkEvent::Data(bytes.to_vec()));
            }
        }

        #[unsafe(method(rfcommChannelClosed:))]
        fn closed(&self, _channel: Option<&IOBluetoothRFCOMMChannel>) {
            if !self.ivars().closed.swap(true, Ordering::SeqCst) {
                let _ = self.ivars().tx.send(LinkEvent::Closed(None));
            }
        }
    }
);

impl Delegate {
    fn new(sink: Sink) -> Retained<Self> {
        let this = Self::alloc().set_ivars(sink);
        unsafe { msg_send![super(this), init] }
    }
}

/// The link thread's run loop. `CFRunLoopPerformBlock` and `CFRunLoopWakeUp` are documented thread-safe.
struct Loop(CFRetained<CFRunLoop>);
unsafe impl Send for Loop {}
unsafe impl Sync for Loop {}

impl Loop {
    /// Make the link thread return from its run loop. Queued as a block, so it is never lost when
    /// the thread is between two runs (a bare `CFRunLoopStop` would be).
    fn kick(&self) {
        let stop = RcBlock::new(|| {
            if let Some(rl) = CFRunLoop::current() {
                rl.stop();
            }
        });
        unsafe {
            self.0
                .perform_block(kCFRunLoopDefaultMode.map(|m| m.as_ref()), Some(&stop));
        }
        self.0.wake_up();
    }
}

enum Out {
    Data(Vec<u8>, Sender<Result<(), LinkError>>),
    Close,
}

pub(crate) struct Link {
    out: Sender<Out>,
    rl: Loop,
}

type Opened = Result<(Link, Receiver<LinkEvent>), LinkError>;

impl Link {
    /// Resolve `service` on the device via SDP and connect. Blocks; call from a worker thread.
    pub(crate) fn connect(device_id: &str, service: u128, timeout: Duration) -> Opened {
        let (ready_tx, ready_rx) = bounded(1);
        let id = device_id.to_owned();
        std::thread::Builder::new()
            .name("rfcomm".into())
            .spawn(move || link_thread(&id, service, timeout, ready_tx))
            .map_err(|e| LinkError::Os(e.to_string()))?;
        // the sync open can't be cancelled; if it outlives the timeout the thread closes the channel itself
        ready_rx
            .recv_timeout(timeout + Duration::from_secs(1))
            .map_err(|_| LinkError::Timeout)?
    }

    pub(crate) fn send(&self, bytes: &[u8]) -> Result<(), LinkError> {
        let (done_tx, done_rx) = bounded(1);
        self.out
            .send(Out::Data(bytes.to_vec(), done_tx))
            .map_err(|_| LinkError::Closed)?;
        self.rl.kick();
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| LinkError::Closed)?
    }

    pub(crate) fn close(&self) {
        let _ = self.out.send(Out::Close);
        self.rl.kick();
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.close();
    }
}

/// Run this thread's run loop for up to `secs`, or until something was handled or `Loop::kick` ran.
fn pump(secs: f64) {
    // a run loop with nothing attached returns at once; sleep so that case can't spin
    if CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, secs, true)
        == CFRunLoopRunResult::Finished
    {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// RFCOMM channels of every cached SDP record that carries `uuid`, in record order.
fn channels(device: &IOBluetoothDevice, uuid: &IOBluetoothSDPUUID) -> Vec<u8> {
    let any: &AnyObject = uuid.as_ref();
    let wanted = NSArray::from_slice(&[any]);
    let Some(records) = (unsafe { device.services() }) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for record in records
        .iter()
        .filter_map(|r| r.downcast::<IOBluetoothSDPServiceRecord>().ok())
    {
        let mut ch = 0u8;
        if unsafe { record.hasServiceFromArray(Some(&wanted)) }
            && unsafe { record.getRFCOMMChannelID(&mut ch) } == 0
            && !out.contains(&ch)
        {
            out.push(ch);
        }
    }
    out
}

fn link_thread(device_id: &str, service: u128, timeout: Duration, ready: Sender<Opened>) {
    let opened = autoreleasepool(|_| open(device_id, service, Instant::now() + timeout / 2));
    let (channel, _delegate, closed, events) = match opened {
        Ok(o) => o,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    let close = || unsafe {
        channel.setDelegate(None);
        channel.closeChannel();
    };
    let Some(rl) = CFRunLoop::current() else {
        close();
        let _ = ready.send(Err(LinkError::Os("no run loop".into())));
        return;
    };
    let (out_tx, out_rx) = unbounded();
    let link = Link {
        out: out_tx,
        rl: Loop(rl),
    };
    // the caller gave up waiting (timeout): `link` drops here and queues its own Close
    let _ = ready.send(Ok((link, events)));

    let mtu = unsafe { channel.getMTU() }.max(1) as usize;
    'run: while !closed.load(Ordering::SeqCst) {
        // a bare run loop never drains autoreleased objects, so give each wait its own pool
        autoreleasepool(|_| pump(3600.0));
        loop {
            match out_rx.try_recv() {
                Ok(Out::Data(bytes, done)) => {
                    let mut res = Ok(());
                    for chunk in bytes.chunks(mtu) {
                        let r = unsafe {
                            channel
                                .writeSync_length(chunk.as_ptr() as *mut c_void, chunk.len() as u16)
                        };
                        if r != 0 {
                            res = Err(LinkError::Os(format!("RFCOMM write failed (0x{r:08x})")));
                            break;
                        }
                    }
                    let _ = done.send(res);
                }
                Ok(Out::Close) | Err(crossbeam_channel::TryRecvError::Disconnected) => break 'run,
                Err(crossbeam_channel::TryRecvError::Empty) => break,
            }
        }
    }
    close();
}

type Channel = (
    Retained<IOBluetoothRFCOMMChannel>,
    Retained<Delegate>,
    Arc<AtomicBool>,
    Receiver<LinkEvent>,
);

/// Find the service's RFCOMM channel and open it. `sdp_deadline` bounds the SDP query only.
fn open(device_id: &str, service: u128, sdp_deadline: Instant) -> Result<Channel, LinkError> {
    let device =
        unsafe { IOBluetoothDevice::deviceWithAddressString(Some(&NSString::from_str(device_id))) }
            .ok_or(LinkError::ServiceNotFound)?;
    let bytes = service.to_be_bytes();
    let uuid = unsafe { IOBluetoothSDPUUID::uuidWithBytes_length(bytes.as_ptr().cast(), 16) }
        .ok_or(LinkError::ServiceNotFound)?;

    let mut candidates = channels(&device, &uuid);
    if candidates.is_empty() {
        // nothing cached for this device yet: ask it, then wait for the records to land
        let r = unsafe { device.performSDPQuery(None) };
        if r != 0 {
            return Err(LinkError::Os(format!("SDP query failed (0x{r:08x})")));
        }
        while candidates.is_empty() && Instant::now() < sdp_deadline {
            pump(0.1);
            candidates = channels(&device, &uuid);
        }
    }
    if candidates.is_empty() {
        return Err(LinkError::ServiceNotFound);
    }
    log::info!("GAIA service candidates on RFCOMM channels {candidates:?}");

    // Same rule as on Linux: the headset lists this UUID on two channels and only one runs GAIA
    // (the other drops the link at once), so one paced try per candidate, first survivor wins.
    let mut last = LinkError::ServiceNotFound;
    for ch in candidates {
        let (tx, rx) = unbounded();
        let closed = Arc::new(AtomicBool::new(false));
        let delegate = Delegate::new(Sink {
            tx,
            closed: closed.clone(),
        });
        let mut channel = None;
        let r = unsafe {
            device.openRFCOMMChannelSync_withChannelID_delegate(
                Some(&mut channel),
                ch,
                Some(delegate.as_ref()),
            )
        };
        let Some(channel) = channel.filter(|_| r == 0) else {
            log::info!("channel {ch} rejected (0x{r:08x})");
            last = LinkError::Os(format!("RFCOMM open failed (0x{r:08x})"));
            continue;
        };
        let settle = Instant::now() + Duration::from_millis(700);
        while !closed.load(Ordering::SeqCst) && Instant::now() < settle {
            pump(0.05);
        }
        if !closed.load(Ordering::SeqCst) {
            return Ok((channel, delegate, closed, rx));
        }
        log::info!("channel {ch} closed right after opening");
        unsafe {
            channel.setDelegate(None);
            channel.closeChannel();
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    Err(last)
}
