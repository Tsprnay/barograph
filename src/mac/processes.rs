//! Lists the processes of the user. macOS does not tell about those of other users.

use std::ffi::c_void;

use crate::apps::Process;

const PATH_MAX: usize = 4096;

pub fn list() -> Vec<Process> {
    let mut pids = vec![0i32; unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) }.max(0) as usize + 64];
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr() as *mut c_void, (pids.len() * 4) as i32) };
    pids.truncate(n.max(0) as usize);
    let (numer, denom) = clock_unit();
    let mut path = vec![0u8; PATH_MAX];
    pids.into_iter()
        .filter_map(|pid| {
            let mut u: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
            if unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, &mut u as *mut _ as *mut libc::rusage_info_t) } != 0 {
                return None;
            }
            let n = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr() as *mut c_void, PATH_MAX as u32) };
            if n <= 0 {
                return None;
            }
            // Ticks of the clock: 1 ns on Intel, about 42 ns on Apple silicon.
            let ns = (u.ri_user_time + u.ri_system_time) as u128 * numer as u128 / denom as u128;
            Some(Process {
                pid: pid as u32,
                created: u.ri_proc_start_abstime,
                name: app_name(&String::from_utf8_lossy(&path[..n as usize])),
                time: (ns / 100) as u64,
                memory: u.ri_phys_footprint,
            })
        })
        .collect()
}

/// Nanoseconds in a tick, as a fraction.
#[allow(deprecated)] // in favour of another crate
fn clock_unit() -> (u32, u32) {
    let mut unit = libc::mach_timebase_info { numer: 1, denom: 1 };
    unsafe { libc::mach_timebase_info(&mut unit) };
    (unit.numer, unit.denom.max(1))
}

/// The app a program belongs to, so that helpers count with it, or else the program.
fn app_name(path: &str) -> String {
    let app = path.split('/').find_map(|part| part.strip_suffix(".app"));
    app.or(path.rsplit('/').next()).unwrap_or(path).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers_belong_to_their_app() {
        let helper = "/Applications/Safari.app/Contents/Frameworks/Helper.app/Contents/MacOS/Helper";
        assert_eq!(app_name(helper), "Safari");
        assert_eq!(app_name("/usr/libexec/trustd"), "trustd");
    }
}
