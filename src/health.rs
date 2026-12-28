use crate::{Args, Reply, Result, Workspace};
use serde_json::{Value, json};

pub(crate) fn run(ws: &Workspace, _: &Args) -> Result<Reply> {
    let mut data = json!({"os":std::env::consts::OS,"arch":std::env::consts::ARCH,
        "available_cpus":std::thread::available_parallelism().ok().map(usize::from)});
    platform(ws, &mut data)?;
    Ok(Reply::new(data))
}

#[cfg(any(target_os = "linux", windows))]
pub(crate) fn top(_: &Workspace, a: &Args) -> Result<Reply> {
    use std::{cmp::Reverse, collections::BinaryHeap};
    let limit = a.num("limit", 10);
    let filter = a.text("name").to_lowercase();
    let mut largest = BinaryHeap::with_capacity(limit + 1);
    let skipped = processes(|pid, name, bytes| {
        if !filter.is_empty() && !name.to_lowercase().contains(&filter) {
            return;
        }
        largest.push(Reverse((bytes, Reverse(pid), name)));
        if largest.len() > limit {
            largest.pop();
        }
    })?;
    let entries:Vec<_>=largest.into_sorted_vec().into_iter().map(|Reverse((bytes,Reverse(pid),name))|
        json!({"name":name,"pid":pid,"resident_bytes":bytes})).collect();
    let mut r = Reply::new(entries);
    r.skipped = skipped;
    Ok(r)
}

#[cfg(target_os = "linux")]
fn processes(mut add: impl FnMut(u32, String, u64)) -> Result<usize> {
    let mut skipped = 0;
    for item in std::fs::read_dir("/proc")? {
        let entry = item?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        let Ok(status) = std::fs::read_to_string(entry.path().join("status")) else {
            skipped += 1;
            continue;
        };
        let Some(name) = status.lines().find_map(|s| s.strip_prefix("Name:")) else {
            skipped += 1;
            continue;
        };
        if let Some(kib) = status
            .lines()
            .find_map(|s| s.strip_prefix("VmRSS:"))
            .and_then(|s| s.split_whitespace().next())
            .and_then(|v| v.parse::<u64>().ok())
        {
            add(pid, name.trim().to_owned(), kib.saturating_mul(1024));
        }
    }
    Ok(skipped)
}

#[cfg(windows)]
fn processes(mut add: impl FnMut(u32, String, u64)) -> Result<usize> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::{
            ProcessStatus::{EnumProcesses, GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
        },
    };
    let mut pids = vec![0u32; 32768];
    let size = std::mem::size_of_val(pids.as_slice()) as u32;
    let mut returned = 0;
    // The process identifier buffer holds exactly size bytes.
    if unsafe { EnumProcesses(pids.as_mut_ptr(), size, &mut returned) } == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    if returned >= size {
        return Err(crate::Error::limit("Process list exceeds 32768 entries"));
    }
    let mut skipped = 0;
    let mut path = vec![0u16; 32768];
    for &pid in &pids[..returned as usize / size_of::<u32>()] {
        let mut count = path.len() as u32;
        let mut usage = PROCESS_MEMORY_COUNTERS::default();
        // Each query uses a non-inheritable handle and a bounded output buffer.
        let ok = unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                skipped += 1;
                continue;
            }
            let success =
                GetProcessMemoryInfo(h, &mut usage, size_of::<PROCESS_MEMORY_COUNTERS>() as u32)
                    != 0
                    && QueryFullProcessImageNameW(
                        h,
                        PROCESS_NAME_WIN32,
                        path.as_mut_ptr(),
                        &mut count,
                    ) != 0;
            CloseHandle(h);
            success
        };
        if !ok {
            skipped += 1;
            continue;
        }
        let name = path[..count as usize]
            .rsplit(|&v| v == u16::from(b'\\'))
            .next()
            .unwrap_or_default();
        add(
            pid,
            String::from_utf16_lossy(name),
            usage.WorkingSetSize as u64,
        );
    }
    Ok(skipped)
}

#[cfg(windows)]
fn platform(ws: &Workspace, data: &mut Value) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{
        Storage::FileSystem::GetDiskFreeSpaceExW,
        System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
    };
    let mut m = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    let path: Vec<u16> = ws.root.as_os_str().encode_wide().chain([0]).collect();
    let mut available = 0;
    // The input path ends in NUL and both output buffers live through the calls.
    unsafe {
        if GlobalMemoryStatusEx(&mut m) == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        if GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) != 0
        {
            data["disk_available_bytes"] = available.into();
        }
    }
    data["memory_total_bytes"] = m.ullTotalPhys.into();
    data["memory_available_bytes"] = m.ullAvailPhys.into();
    Ok(())
}

#[cfg(unix)]
fn platform(ws: &Workspace, data: &mut Value) -> Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(ws.root.as_os_str().as_bytes()).expect("validated path");
    let mut out = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // statvfs writes to out on success. The initialized path remains valid throughout.
    unsafe {
        if libc::statvfs(path.as_ptr(), out.as_mut_ptr()) == 0 {
            let stats = out.assume_init();
            let available = u128::from(stats.f_bavail) * u128::from(stats.f_frsize);
            data["disk_available_bytes"] = u64::try_from(available).unwrap_or(u64::MAX).into();
        }
    }
    #[cfg(target_os = "linux")]
    linux(data);
    Ok(())
}

#[cfg(target_os = "linux")]
fn linux(data: &mut Value) {
    fn read(path: &str) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }
    let memory = read("/proc/meminfo");
    for (name, key) in [
        ("MemAvailable:", "memory_available_bytes"),
        ("MemTotal:", "memory_total_bytes"),
        ("SwapTotal:", "swap_total_bytes"),
        ("SwapFree:", "swap_free_bytes"),
    ] {
        if let Some(n) = memory
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|s| s.split_whitespace().next())
            .and_then(|v| v.parse::<u64>().ok())
        {
            data[key] = n.saturating_mul(1024).into();
        }
    }
    cgroup(data, &read("/proc/self/cgroup"));
    if let Some(n) = read("/proc/loadavg")
        .split_whitespace()
        .next()
        .and_then(|v| v.parse::<f64>().ok())
    {
        data["load_1m"] = n.into()
    }
    for line in read("/proc/vmstat").lines() {
        let Some((counter, value)) = line.split_once(' ') else {
            continue;
        };
        let key = match counter {
            "pswpin" => "swap_in_pages",
            "pswpout" => "swap_out_pages",
            "oom_kill" => "oom_kill",
            _ => continue,
        };
        if let Ok(n) = value.parse::<u64>() {
            data[key] = n.into()
        }
    }
    for line in read("/proc/pressure/memory").lines() {
        let Some((class, rest)) = line.split_once(" avg10=") else {
            continue;
        };
        if matches!(class, "some" | "full")
            && let Some(avg) = rest
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<f64>().ok())
        {
            data[format!("memory_psi_{class}_avg10")] = avg.into()
        }
    }
}

#[cfg(target_os = "linux")]
fn cgroup(data: &mut Value, membership: &str) {
    use std::path::{Component, Path};
    let Some(relative) = membership.lines().find_map(|s| s.strip_prefix("0::/")) else {
        return;
    };
    let relative = Path::new(relative);
    if !relative
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
    {
        return;
    }
    let base = Path::new("/sys/fs/cgroup");
    let group = base.join(relative);
    let mut margin = None;
    for dir in group.ancestors().take_while(|d| d.starts_with(base)) {
        let number = |file: &str| {
            std::fs::read_to_string(dir.join(file))
                .ok()?
                .trim()
                .parse::<u64>()
                .ok()
        };
        let limit = number("memory.max");
        if dir != group && limit.is_none() {
            continue;
        }
        let Some(current) = number("memory.current") else {
            continue;
        };
        if dir == group {
            data["cgroup_current_bytes"] = current.into();
            if let Some(limit) = limit {
                data["cgroup_limit_bytes"] = limit.into();
            }
        }
        if let Some(limit) = limit {
            let remaining = limit.saturating_sub(current);
            margin = Some(remaining.min(margin.unwrap_or(u64::MAX)));
        }
    }
    if let Some(remaining) = margin {
        data["cgroup_margin_bytes"] = remaining.into();
    }
}
