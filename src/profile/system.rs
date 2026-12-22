//! The memory this process may use: its cgroup's limit on Linux, when it
//! has one below physical memory, and physical memory otherwise.

use {super::memory::UndetectedMemory, std::num::NonZeroU64};

/// Memory available to this process, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemMemory {
    bytes: NonZeroU64,
}

impl SystemMemory {
    pub async fn detect() -> Result<Self, UndetectedMemory> {
        let physical = Self::physical()?;
        let limit = Self::cgroup_limit().await?;
        let bytes = limit.map_or(physical, |l| l.min(physical));
        NonZeroU64::new(bytes)
            .map(|bytes| Self { bytes })
            .ok_or_else(|| UndetectedMemory("no memory reported".into()))
    }

    pub fn bytes(self) -> NonZeroU64 { self.bytes }

    #[cfg(target_os = "macos")]
    fn physical() -> Result<u64, UndetectedMemory> {
        let mut bytes: u64 = 0;
        let mut len = std::mem::size_of::<u64>();
        // SAFETY: `hw.memsize` is a 64-bit integer; `bytes` and `len`
        // describe a buffer of exactly that size.
        let rc = unsafe {
            libc::sysctlbyname(
                c"hw.memsize".as_ptr(),
                (&raw mut bytes).cast(),
                &raw mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 {
            return Err(UndetectedMemory(format!(
                "sysctl hw.memsize: {}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(bytes)
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn physical() -> Result<u64, UndetectedMemory> {
        // SAFETY: `sysconf` only reads system configuration.
        let (pages, size) = unsafe {
            (
                libc::sysconf(libc::_SC_PHYS_PAGES),
                libc::sysconf(libc::_SC_PAGESIZE),
            )
        };
        match (u64::try_from(pages), u64::try_from(size)) {
            (Ok(pages), Ok(size)) => Ok(pages.saturating_mul(size)),
            _ => {
                Err(UndetectedMemory(format!(
                    "sysconf: {}",
                    std::io::Error::last_os_error()
                )))
            },
        }
    }

    #[cfg(windows)]
    fn physical() -> Result<u64, UndetectedMemory> {
        use windows_sys::Win32::System::SystemInformation::{
            GlobalMemoryStatusEx,
            MEMORYSTATUSEX,
        };
        // SAFETY: an all-zero MEMORYSTATUSEX is valid; `dwLength` is set
        // before the call, as the API requires.
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        // SAFETY: `status` is a valid, initialised MEMORYSTATUSEX.
        if unsafe { GlobalMemoryStatusEx(&raw mut status) } == 0 {
            return Err(UndetectedMemory(format!(
                "GlobalMemoryStatusEx: {}",
                std::io::Error::last_os_error()
            )));
        }
        Ok(status.ullTotalPhys)
    }

    #[cfg(not(any(unix, windows)))]
    fn physical() -> Result<u64, UndetectedMemory> {
        Err(UndetectedMemory(
            "unsupported operating system".into(),
        ))
    }

    #[cfg(target_os = "linux")]
    async fn cgroup_limit() -> Result<Option<u64>, UndetectedMemory> {
        super::cgroup::Cgroup::limit().await
    }

    #[cfg(not(target_os = "linux"))]
    async fn cgroup_limit() -> Result<Option<u64>, UndetectedMemory> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn this_machine_has_at_least_a_gigabyte() {
        let m = SystemMemory::detect().await.unwrap();
        assert!(m.bytes().get() >= 1 << 30, "{m:?}");
    }
}
