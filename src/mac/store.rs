//! Settings on disk: the user defaults of the app.

use objc2_foundation::{NSNumber, NSString, NSUserDefaults};

use crate::settings::KEY;

fn full(key: &str, name: &str) -> objc2::rc::Retained<NSString> {
    NSString::from_str(key.strip_prefix(KEY).unwrap_or(key).trim_start_matches('\\')).stringByAppendingString(&NSString::from_str(name))
}

pub fn get(key: &str, name: &str) -> Option<u32> {
    let v = NSUserDefaults::standardUserDefaults().objectForKey(&full(key, name))?;
    v.downcast::<NSNumber>().ok().map(|n| n.as_u32())
}

pub fn set(key: &str, name: &str, v: u32) {
    unsafe { NSUserDefaults::standardUserDefaults().setObject_forKey(Some(&NSNumber::new_u32(v)), &full(key, name)) };
}

pub fn get_text(key: &str, name: &str) -> Option<String> {
    let v = NSUserDefaults::standardUserDefaults().objectForKey(&full(key, name))?;
    v.downcast::<NSString>().ok().map(|s| s.to_string())
}

pub fn set_text(key: &str, name: &str, v: &str) {
    unsafe { NSUserDefaults::standardUserDefaults().setObject_forKey(Some(&NSString::from_str(v)), &full(key, name)) };
}
