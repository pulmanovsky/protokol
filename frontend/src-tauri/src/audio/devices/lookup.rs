//! Finding audio devices without opening any of them.
//!
//! cpal's `input_devices()` / `output_devices()` and its
//! `supported_*_configs()` open each device on the Mac (an AudioUnit is made
//! for it) to see whether it has inputs or outputs. A third-party virtual
//! driver whose app is not running (Microsoft Teams Audio, ZoomAudioDevice,
//! Steam Streaming …) can stop answering when it is opened like that, and
//! then stays stuck for every app on the Mac: the recording start hung at
//! 00:00:00, and a call page waited for its device list without end. So on
//! the Mac a device is found by its name and the lists ask only for
//! properties (name, number of streams): the one device that is opened is
//! the one a recording uses. Each property read still runs on a side thread
//! with a time limit, and a device that does not answer is left out.

use std::collections::HashSet;
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait};
use log::warn;
use once_cell::sync::Lazy;

/// How long one device may take to say whether it has inputs or outputs
const CHECK_LIMIT: Duration = Duration::from_millis(1500);

/// Devices that did not answer in time: left out until their answer comes
static STUCK: Lazy<Mutex<HashSet<String>>> = Lazy::new(|| Mutex::new(HashSet::new()));

fn is_stuck(name: &str) -> bool {
    STUCK.lock().map(|s| s.contains(name)).unwrap_or(false)
}

/// The device with this name. The system default is tried first, then all
/// devices by name only; `input` picks the direction the caller will use.
pub fn device_by_name(host: &cpal::Host, name: &str, input: bool) -> Option<cpal::Device> {
    let default = if input { host.default_input_device() } else { host.default_output_device() };
    if let Some(d) = default {
        if d.name().ok().as_deref() == Some(name) {
            return Some(d);
        }
    }
    #[cfg(feature = "test-hooks")]
    if input && pretend::is(name) {
        return pretend::device(host);
    }
    if is_stuck(name) {
        warn!("Audio device '{}' did not answer earlier: not used", name);
        return None;
    }
    named(host, name, input)
}

#[cfg(not(target_os = "macos"))]
fn named(host: &cpal::Host, name: &str, _input: bool) -> Option<cpal::Device> {
    host.devices().ok()?.find(|d| d.name().ok().as_deref() == Some(name))
}

/// A Bluetooth headset is two devices with one name on the Mac, the
/// microphone and the sound output: the half with the asked direction is
/// taken, not the first one with the name.
#[cfg(target_os = "macos")]
fn named(host: &cpal::Host, name: &str, input: bool) -> Option<cpal::Device> {
    // cpal does not give a device's id, but it lists the devices in the
    // order the system does. A list that changed between the two readings is
    // read again.
    for _ in 0..3 {
        let before = hal::devices();
        let listed: Vec<cpal::Device> = host.devices().ok()?.collect();
        if listed.len() != before.len() || hal::devices() != before {
            continue;
        }
        let mut same: Vec<(u32, cpal::Device)> =
            before.into_iter().zip(listed).filter(|(_, d)| d.name().ok().as_deref() == Some(name)).collect();
        let half = same.iter().position(|(id, _)| hal::streams(*id, input) > 0).unwrap_or(0);
        return (!same.is_empty()).then(|| same.swap_remove(half).1);
    }
    host.devices().ok()?.find(|d| d.name().ok().as_deref() == Some(name))
}

/// Runs `f` on a side thread and waits at most `limit`. None when it did not
/// finish in time (the thread is left behind, blocked in the driver).
pub fn within<T: Send + 'static>(limit: Duration, what: &str, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("audio-device-check".into())
        .spawn(move || {
            let _ = tx.send(f());
        });
    if spawned.is_err() {
        return None;
    }
    match rx.recv_timeout(limit) {
        Ok(v) => Some(v),
        Err(_) => {
            warn!("{} did not answer within {} ms: skipped (a virtual audio driver may be stuck)", what, limit.as_millis());
            None
        }
    }
}

/// Device checks still running (blocked in a driver): not started again, so
/// a stuck device costs one waiting thread, not one per list
static PROBING: Lazy<Mutex<HashSet<(String, bool)>>> = Lazy::new(|| Mutex::new(HashSet::new()));

/// Names of the devices with inputs (`input`) or outputs. The system default
/// is listed without a check; every other device is checked with a time
/// limit, and one that does not answer is left out and remembered. Until
/// macOS allows the microphone only the default microphone is listed.
pub fn device_names(host: &cpal::Host, input: bool) -> Vec<String> {
    let default = if input { host.default_input_device() } else { host.default_output_device() }
        .and_then(|d| d.name().ok());
    let mut names: Vec<String> = default.iter().cloned().collect();
    if input && !microphone_allowed() {
        return names;
    }
    for (name, check) in candidates(host, input) {
        if Some(&name) == default.as_ref() || is_stuck(&name) {
            continue;
        }
        if ask(&name, input, check) == Some(true) {
            names.push(name);
        }
    }
    names
}

/// Puts one question to a device, within the time limit. A device that does
/// not answer is left out until it does: a headset that is only just
/// connecting may be slow once, and is not lost for the rest of the run.
fn ask<T: Send + 'static>(name: &str, input: bool, question: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let key = (name.to_string(), input);
    // Another list may be asking the same device right now (the settings
    // while a recording starts): its turn is waited for, else a device that
    // works would be missing here. A stuck one is not waited for.
    let asked = Instant::now();
    while !PROBING.lock().ok()?.insert(key.clone()) {
        if is_stuck(name) || asked.elapsed() > CHECK_LIMIT {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let answer = within(CHECK_LIMIT, &format!("Audio device '{}'", name), move || {
        let answer = question();
        // Both under one lock, as below: a late answer always clears the mark
        if let Ok(mut probing) = PROBING.lock() {
            probing.remove(&key);
            if let Ok(mut stuck) = STUCK.lock() {
                stuck.remove(&key.0);
            }
        }
        answer
    });
    if answer.is_none() {
        if let Ok(probing) = PROBING.lock() {
            if probing.contains(&(name.to_string(), input)) {
                if let Ok(mut stuck) = STUCK.lock() {
                    stuck.insert(name.to_string());
                }
            }
        }
    }
    answer
}

/// What a device is, as far as the choice of a microphone needs it
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Usb,
    /// Plugged in some other way
    Wired,
    BuiltIn,
    Bluetooth,
    /// A program that shows itself as a device, several devices joined into
    /// one, a phone near by, or not known: never taken unasked
    Other,
}

/// One microphone as the system describes it, without opening it
#[derive(Debug, Clone, PartialEq)]
pub struct Microphone {
    pub name: String,
    pub kind: Kind,
    /// It says it is connected and has one steady sound format. A headset
    /// that is only just connecting is listed before that.
    pub ready: bool,
    /// The same in the system's numbers, for the journal
    pub says: String,
}

/// The microphones the system lists, and the one it uses itself
#[derive(Debug, Clone, Default)]
pub struct Microphones {
    pub default: Option<String>,
    pub all: Vec<Microphone>,
}

/// The microphone macOS uses itself
pub fn default_microphone() -> Option<String> {
    #[cfg(feature = "test-hooks")]
    if let Some(name) = pretend::default() {
        return Some(name);
    }
    cpal::default_host().default_input_device().and_then(|d| d.name().ok())
}

/// The device behind a name at this moment
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Glance {
    /// The microphone macOS uses
    pub default: Option<String>,
    /// The system's number of the microphone with the asked name: a headset
    /// that went away and came back has a new one. None: no such microphone.
    pub id: Option<u32>,
}

/// A look at one microphone, cheap enough for every second. None when the
/// system does not answer, or says nothing at all.
pub fn glance(name: &str) -> Option<Glance> {
    #[cfg(feature = "test-hooks")]
    if pretend::is(name) {
        return Some(Glance { default: default_microphone(), id: (pretend::now() != pretend::Now::Off).then_some(u32::MAX) });
    }
    #[cfg(target_os = "macos")]
    {
        let name = name.to_string();
        ask("The microphone in use", true, move || {
            let devices = hal::devices();
            if devices.is_empty() {
                return None;
            }
            let id = devices.into_iter().find(|id| hal::name(*id).as_deref() == Some(name.as_str()) && hal::streams(*id, true) > 0);
            Some(Glance { default: default_microphone(), id })
        })
        .flatten()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = name;
        Some(Glance { default: default_microphone(), id: Some(0) })
    }
}

/// Blocks while the devices are asked (each within the time limit)
pub fn microphones() -> Microphones {
    let default = default_microphone();
    #[cfg(target_os = "macos")]
    let all = {
        let mut all: Vec<Microphone> = Vec::new();
        for id in hal::devices() {
            let Some(name) = hal::name(id) else { continue };
            // The two halves of a headset have one name: asked apart, so a
            // slow answer of one is not taken for the other's
            let Some(Some((kind, ready, says))) = ask(&name, true, move || hal::microphone(id)) else { continue };
            if !all.iter().any(|m| m.name == name) {
                all.push(Microphone { name, kind, ready, says });
            }
        }
        all
    };
    #[cfg(not(target_os = "macos"))]
    let all: Vec<Microphone> = device_names(&cpal::default_host(), true)
        .into_iter()
        .map(|name| Microphone { name, kind: Kind::Wired, ready: true, says: String::new() })
        .collect();
    #[cfg(feature = "test-hooks")]
    let all = all.into_iter().chain(pretend::listed()).collect();
    Microphones { default, all }
}

/// Test builds only: a headset that is not there, to see a recording lose it
/// and return to it. PROTOKOL_TEST_HEADSET=<file> gives a second name to the
/// microphone macOS uses; the file says what the headset does now: no file is
/// switched off, «half» listed but not ready, «refuses» ready but not opening,
/// «silent» gives only zeros, «moved» gives twice the sound, as when another
/// microphone is put under its stream, anything else works. With
/// PROTOKOL_TEST_HEADSET_DEFAULT macOS seems to use it while it works.
#[cfg(feature = "test-hooks")]
pub mod pretend {
    use super::*;

    const NAME: &str = "Пробна гарнітура";

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Now {
        Off,
        Half,
        Refuses,
        Silent,
        Moved,
        On,
    }

    pub fn is(name: &str) -> bool {
        name == NAME && std::env::var_os("PROTOKOL_TEST_HEADSET").is_some()
    }

    pub fn now() -> Now {
        let Some(said) = std::env::var_os("PROTOKOL_TEST_HEADSET").and_then(|file| std::fs::read_to_string(file).ok()) else {
            return Now::Off;
        };
        match said.trim() {
            "half" => Now::Half,
            "refuses" => Now::Refuses,
            "silent" => Now::Silent,
            "moved" => Now::Moved,
            _ => Now::On,
        }
    }

    pub(super) fn default() -> Option<String> {
        let stands_in = std::env::var_os("PROTOKOL_TEST_HEADSET").is_some() && std::env::var_os("PROTOKOL_TEST_HEADSET_DEFAULT").is_some();
        (stands_in && matches!(now(), Now::Silent | Now::On)).then(|| NAME.to_string())
    }

    pub(super) fn listed() -> Option<Microphone> {
        let now = now();
        (now != Now::Off).then(|| Microphone { name: NAME.into(), kind: Kind::Bluetooth, ready: now != Now::Half, says: format!("test, {:?}", now) })
    }

    pub(super) fn device(host: &cpal::Host) -> Option<cpal::Device> {
        matches!(now(), Now::Silent | Now::Moved | Now::On).then(|| host.default_input_device()).flatten()
    }
}

/// Asks one device whether it has inputs or outputs
type Check = Box<dyn FnOnce() -> bool + Send>;

/// Every device with its name and the question to ask it. On the Mac the
/// question is a property read (how many streams the device has in that
/// direction): the device is not opened.
#[cfg(target_os = "macos")]
fn candidates(_host: &cpal::Host, input: bool) -> Vec<(String, Check)> {
    hal::devices()
        .into_iter()
        .filter_map(|id| Some((hal::name(id)?, Box::new(move || hal::streams(id, input) > 0) as Check)))
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn candidates(host: &cpal::Host, input: bool) -> Vec<(String, Check)> {
    let Ok(devices) = host.devices() else { return Vec::new() };
    devices
        .filter_map(|device| {
            let name = device.name().ok()?;
            let check: Check = Box::new(move || {
                if input {
                    device.supported_input_configs().map(|mut c| c.next().is_some()).unwrap_or(false)
                } else {
                    device.supported_output_configs().map(|mut c| c.next().is_some()).unwrap_or(false)
                }
            });
            Some((name, check))
        })
        .collect()
}

/// Core Audio property reads: what the Mac knows about a device, asked
/// without opening it
#[cfg(target_os = "macos")]
mod hal {
    use std::ffi::{c_void, CStr};
    use std::os::raw::c_char;

    #[repr(C)]
    struct Address {
        selector: u32,
        scope: u32,
        element: u32,
    }

    #[link(name = "CoreAudio", kind = "framework")]
    extern "C" {
        fn AudioObjectGetPropertyDataSize(
            object: u32,
            address: *const Address,
            qualifier_size: u32,
            qualifier: *const c_void,
            size: *mut u32,
        ) -> i32;
        fn AudioObjectGetPropertyData(
            object: u32,
            address: *const Address,
            qualifier_size: u32,
            qualifier: *const c_void,
            size: *mut u32,
            data: *mut c_void,
        ) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringGetCString(string: *const c_void, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
        fn CFRelease(object: *const c_void);
    }

    const fn code(c: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*c)
    }

    /// kAudioObjectSystemObject
    const SYSTEM: u32 = 1;
    /// kAudioHardwarePropertyDevices
    const DEVICES: u32 = code(b"dev#");
    /// kAudioObjectPropertyName
    const NAME: u32 = code(b"lnam");
    /// kAudioDevicePropertyStreams
    const STREAMS: u32 = code(b"stm#");
    const GLOBAL: u32 = code(b"glob");
    const INPUT: u32 = code(b"inpt");
    const OUTPUT: u32 = code(b"outp");
    /// kAudioDevicePropertyTransportType
    const TRANSPORT: u32 = code(b"tran");
    /// kAudioDevicePropertyDeviceIsAlive
    const ALIVE: u32 = code(b"livn");
    /// kAudioDevicePropertyNominalSampleRate
    const RATE: u32 = code(b"nsrt");
    /// kAudioDevicePropertyStreamFormat
    const FORMAT: u32 = code(b"sfmt");
    /// kAudioDevicePropertyDeviceIsRunningSomewhere
    const IN_USE: u32 = code(b"gone");
    /// kCFStringEncodingUTF8
    const UTF8: u32 = 0x0800_0100;

    fn size(object: u32, address: &Address) -> Option<u32> {
        let mut size = 0u32;
        let status = unsafe { AudioObjectGetPropertyDataSize(object, address, 0, std::ptr::null(), &mut size) };
        (status == 0).then_some(size)
    }

    /// Ids of all audio devices
    pub fn devices() -> Vec<u32> {
        let address = Address { selector: DEVICES, scope: GLOBAL, element: 0 };
        let Some(bytes) = size(SYSTEM, &address) else { return Vec::new() };
        let mut ids = vec![0u32; bytes as usize / std::mem::size_of::<u32>()];
        if ids.is_empty() {
            return ids;
        }
        let mut bytes = (ids.len() * std::mem::size_of::<u32>()) as u32;
        let status = unsafe {
            AudioObjectGetPropertyData(SYSTEM, &address, 0, std::ptr::null(), &mut bytes, ids.as_mut_ptr() as *mut c_void)
        };
        if status != 0 {
            return Vec::new();
        }
        ids.truncate(bytes as usize / std::mem::size_of::<u32>());
        ids
    }

    /// The device's name, the same one cpal gives
    pub fn name(device: u32) -> Option<String> {
        let address = Address { selector: NAME, scope: OUTPUT, element: 0 };
        let mut string: *const c_void = std::ptr::null();
        let mut bytes = std::mem::size_of::<*const c_void>() as u32;
        let status = unsafe {
            AudioObjectGetPropertyData(device, &address, 0, std::ptr::null(), &mut bytes, &mut string as *mut _ as *mut c_void)
        };
        if status != 0 || string.is_null() {
            return None;
        }
        let mut buffer = [0 as c_char; 1024];
        let ok = unsafe { CFStringGetCString(string, buffer.as_mut_ptr(), buffer.len() as isize, UTF8) };
        unsafe { CFRelease(string) };
        if ok == 0 {
            return None;
        }
        Some(unsafe { CStr::from_ptr(buffer.as_ptr()) }.to_string_lossy().into_owned())
    }

    /// How many input (`input`) or output streams the device has
    pub fn streams(device: u32, input: bool) -> usize {
        let address = Address { selector: STREAMS, scope: if input { INPUT } else { OUTPUT }, element: 0 };
        size(device, &address).map_or(0, |bytes| bytes as usize / std::mem::size_of::<u32>())
    }

    /// AudioStreamBasicDescription
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Format {
        rate: f64,
        id: u32,
        flags: u32,
        bytes_per_packet: u32,
        frames_per_packet: u32,
        bytes_per_frame: u32,
        channels: u32,
        bits: u32,
        reserved: u32,
    }

    /// One property that is a plain number (or a plain row of them), or the
    /// system's own error code. `T` has the property's exact layout.
    fn value<T: Copy + Default>(object: u32, selector: u32, scope: u32) -> Result<T, i32> {
        let address = Address { selector, scope, element: 0 };
        let mut value = T::default();
        let mut bytes = std::mem::size_of::<T>() as u32;
        let status = unsafe {
            AudioObjectGetPropertyData(object, &address, 0, std::ptr::null(), &mut bytes, &mut value as *mut T as *mut c_void)
        };
        if status == 0 { Ok(value) } else { Err(status) }
    }

    /// The system's error code as it is written in its headers («who?»), or the number
    fn error(status: i32) -> String {
        let letters = status.to_be_bytes();
        if letters.iter().all(|c| (0x20..0x7F).contains(c)) {
            String::from_utf8_lossy(&letters).into_owned()
        } else {
            status.to_string()
        }
    }

    fn kind(transport: u32) -> super::Kind {
        use super::Kind;
        match &transport.to_be_bytes() {
            b"usb " => Kind::Usb,
            b"thun" | b"pci " | b"1394" => Kind::Wired,
            b"bltn" => Kind::BuiltIn,
            b"blue" | b"blea" => Kind::Bluetooth,
            _ => Kind::Other,
        }
    }

    /// What the device is, whether it can be opened as a microphone now, and
    /// its own numbers for the journal. None when it is not a microphone.
    pub fn microphone(device: u32) -> Option<(super::Kind, bool, String)> {
        if streams(device, true) == 0 {
            return None;
        }
        let transport = value::<u32>(device, TRANSPORT, GLOBAL).unwrap_or(0);
        let alive = value::<u32>(device, ALIVE, GLOBAL);
        let rate = value::<f64>(device, RATE, GLOBAL);
        let format = value::<Format>(device, FORMAT, INPUT);
        let in_use = value::<u32>(device, IN_USE, GLOBAL).unwrap_or(0) != 0;
        let ready = alive.map_or(true, |a| a != 0)
            && matches!((&rate, &format), (Ok(r), Ok(f)) if *r > 0.0 && f.channels > 0 && (r - f.rate).abs() < 1.0);
        let says = format!(
            "{:?}, {}, device {}, stream {}{}",
            kind(transport),
            match alive {
                Ok(0) => "not alive".to_string(),
                Ok(_) => "alive".to_string(),
                Err(e) => format!("alive: error {}", error(e)),
            },
            rate.map_or_else(|e| format!("error {}", error(e)), |r| format!("{r} Hz")),
            format.map_or_else(|e| format!("error {}", error(e)), |f| format!("{} Hz × {}", f.rate, f.channels)),
            if in_use { ", in use" } else { "" },
        );
        Some((kind(transport), ready, says))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_microphone_is_told_by_how_it_is_connected() {
            use super::super::Kind;
            assert_eq!(kind(code(b"usb ")), Kind::Usb);
            assert_eq!(kind(code(b"bltn")), Kind::BuiltIn);
            assert_eq!(kind(code(b"blue")), Kind::Bluetooth);
            // Programs, joined devices and what is not known are never taken unasked
            assert_eq!(kind(code(b"virt")), Kind::Other);
            assert_eq!(kind(code(b"grup")), Kind::Other);
            assert_eq!(kind(0), Kind::Other);
            assert_eq!(std::mem::size_of::<Format>(), 40);
            assert_eq!(error(0x7768_6F3F), "who?");
            assert_eq!(error(-50), "-50");
        }

        /// What the Mac says about its microphones, to be read by eye:
        /// cargo test --lib microphones_of_this_mac -- --ignored --nocapture
        #[test]
        #[ignore]
        fn microphones_of_this_mac() {
            let found = super::super::microphones();
            assert!(found.all.iter().all(|m| !m.name.is_empty()));
            for m in &found.all {
                println!("{} | ready {} | {}{}", m.name, m.ready, m.says, if Some(&m.name) == found.default.as_ref() { " | default" } else { "" });
            }
        }

        #[test]
        fn codes_are_the_core_audio_ones() {
            assert_eq!(DEVICES, 0x6465_7623);
            assert_eq!(NAME, 0x6C6E_616D);
            assert_eq!(STREAMS, 0x7374_6D23);
            assert_eq!(GLOBAL, 0x676C_6F62);
            assert_eq!(INPUT, 0x696E_7074);
            assert_eq!(OUTPUT, 0x6F75_7470);
        }

        /// The lists come back (each device within its time limit) and
        /// carry real names. Touches the real devices of the Mac, so it is
        /// run by hand: cargo test --lib lists_ask_for_properties_only -- --ignored
        #[test]
        #[ignore]
        fn lists_ask_for_properties_only() {
            let host = cpal::default_host();
            for input in [false, true] {
                let names = super::super::device_names(&host, input);
                assert!(names.iter().all(|n| !n.is_empty()));
            }
        }
    }
}

#[cfg(target_os = "macos")]
#[link(name = "AVFoundation", kind = "framework")]
extern "C" {}

/// AVFoundation's status for the microphone: 0 not determined, 1 restricted,
/// 2 denied, 3 authorized; None when it cannot be asked. It is the answer of
/// the first call in a run: a leave given later through another door (the
/// question that comes when the microphone is opened) does not change it.
/// What the app shows comes from `permissions::microphone_access`.
#[cfg(target_os = "macos")]
pub fn microphone_status() -> Option<isize> {
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    let device_class = AnyClass::get(c"AVCaptureDevice")?;
    let string_class = AnyClass::get(c"NSString")?;
    // AVMediaTypeAudio
    let media: *mut AnyObject = unsafe { msg_send![string_class, stringWithUTF8String: c"soun".as_ptr()] };
    if media.is_null() {
        return None;
    }
    let status: isize = unsafe { msg_send![device_class, authorizationStatusForMediaType: media] };
    Some(status)
}

#[cfg(not(target_os = "macos"))]
pub fn microphone_status() -> Option<isize> {
    Some(3)
}

/// The microphone may be opened without waiting for macOS to ask
fn microphone_allowed() -> bool {
    crate::audio::permissions::microphone_access() == crate::audio::permissions::Access::Granted
}

#[cfg(test)]
mod asking {
    use super::*;

    #[test]
    fn two_lists_asking_one_device_both_get_an_answer() {
        let slow = || {
            std::thread::sleep(Duration::from_millis(150));
            true
        };
        let other = std::thread::spawn(move || ask("Desk microphone (asked twice)", true, slow));
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(ask("Desk microphone (asked twice)", true, || true), Some(true));
        assert_eq!(other.join().unwrap(), Some(true));
    }

    #[test]
    fn a_stuck_device_holds_nobody_up_and_comes_back_when_it_answers() {
        let name = "Conference driver (stuck)";
        let (release, held) = mpsc::channel::<()>();
        assert_eq!(ask(name, true, move || held.recv().is_ok()), None);
        assert!(is_stuck(name));
        let asked = Instant::now();
        assert_eq!(ask(name, true, || true), None);
        assert!(asked.elapsed() < Duration::from_millis(500));
        release.send(()).unwrap();
        let waited = Instant::now();
        while is_stuck(name) && waited.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(ask(name, true, || true), Some(true));
    }
}
