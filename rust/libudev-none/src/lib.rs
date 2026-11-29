//! The part of libudev's interface that gilrs names, with no library behind it.
//!
//! The desktop client starts gilrs with `GILRS_DISABLE_UDEV` set, so gilrs discovers
//! controllers by watching `/dev/input` (its own path for sandboxes without udev) and
//! never calls these. Linking the real libudev would make `libudev.so.1` a new library
//! every player's system must provide. Each function answers as libudev does when it has
//! nothing: a null object, or an error code.
#![forbid(unsafe_code)]
#![allow(non_camel_case_types)]

use std::os::raw::{c_char, c_int};
use std::ptr::{null, null_mut};

macro_rules! opaque {
    ($($name:ident),*) => {$(
        #[repr(C)]
        pub struct $name {
            _private: [u8; 0],
        }
    )*};
}
opaque!(udev, udev_list_entry, udev_device, udev_monitor, udev_enumerate);

pub fn udev_new() -> *mut udev {
    null_mut()
}
pub fn udev_ref(_udev: *mut udev) -> *mut udev {
    null_mut()
}
pub fn udev_unref(_udev: *mut udev) -> *mut udev {
    null_mut()
}

pub fn udev_device_get_action(_device: *mut udev_device) -> *const c_char {
    null()
}
pub fn udev_device_get_devnode(_device: *mut udev_device) -> *const c_char {
    null()
}
pub fn udev_device_get_properties_list_entry(_device: *mut udev_device) -> *mut udev_list_entry {
    null_mut()
}
pub fn udev_device_get_property_value(_device: *mut udev_device, _key: *const c_char) -> *const c_char {
    null()
}
pub fn udev_device_get_syspath(_device: *mut udev_device) -> *const c_char {
    null()
}
pub fn udev_device_new_from_syspath(_udev: *mut udev, _syspath: *const c_char) -> *mut udev_device {
    null_mut()
}
pub fn udev_device_ref(_device: *mut udev_device) -> *mut udev_device {
    null_mut()
}
pub fn udev_device_unref(_device: *mut udev_device) -> *mut udev_device {
    null_mut()
}

pub fn udev_enumerate_add_match_property(
    _enumerate: *mut udev_enumerate,
    _property: *const c_char,
    _value: *const c_char,
) -> c_int {
    -1
}
pub fn udev_enumerate_add_match_subsystem(_enumerate: *mut udev_enumerate, _subsystem: *const c_char) -> c_int {
    -1
}
pub fn udev_enumerate_get_list_entry(_enumerate: *mut udev_enumerate) -> *mut udev_list_entry {
    null_mut()
}
pub fn udev_enumerate_new(_udev: *mut udev) -> *mut udev_enumerate {
    null_mut()
}
pub fn udev_enumerate_scan_devices(_enumerate: *mut udev_enumerate) -> c_int {
    -1
}
pub fn udev_enumerate_unref(_enumerate: *mut udev_enumerate) -> *mut udev_enumerate {
    null_mut()
}

pub fn udev_list_entry_get_name(_entry: *mut udev_list_entry) -> *const c_char {
    null()
}
pub fn udev_list_entry_get_next(_entry: *mut udev_list_entry) -> *mut udev_list_entry {
    null_mut()
}
pub fn udev_list_entry_get_value(_entry: *mut udev_list_entry) -> *const c_char {
    null()
}

pub fn udev_monitor_enable_receiving(_monitor: *mut udev_monitor) -> c_int {
    -1
}
pub fn udev_monitor_filter_add_match_subsystem_devtype(
    _monitor: *mut udev_monitor,
    _subsystem: *const c_char,
    _devtype: *const c_char,
) -> c_int {
    -1
}
pub fn udev_monitor_get_fd(_monitor: *mut udev_monitor) -> c_int {
    -1
}
pub fn udev_monitor_new_from_netlink(_udev: *mut udev, _name: *const c_char) -> *mut udev_monitor {
    null_mut()
}
pub fn udev_monitor_receive_device(_monitor: *mut udev_monitor) -> *mut udev_device {
    null_mut()
}
pub fn udev_monitor_unref(_monitor: *mut udev_monitor) -> *mut udev_monitor {
    null_mut()
}

#[cfg(test)]
mod tests {
    // Without a library every object is absent, so a caller that tried udev would stop
    // at its first null rather than read through it.
    #[test]
    fn every_object_is_absent() {
        let udev = super::udev_new();
        assert!(udev.is_null());
        assert!(super::udev_enumerate_new(udev).is_null());
        assert!(super::udev_monitor_new_from_netlink(udev, std::ptr::null()).is_null());
        assert_eq!(super::udev_monitor_get_fd(std::ptr::null_mut()), -1);
    }
}
