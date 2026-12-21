//! The memory limit of this process's Linux control group (v1 or v2),
//! including the limits of the groups it is nested in.

use {
    super::memory::UndetectedMemory,
    std::path::{Path, PathBuf},
};

/// More than any of the files read here.
const MAX_BYTES: usize = 1 << 16;

/// v1 reports "no limit" as a page-rounded `i64::MAX`.
const V1_UNLIMITED: u64 = 1 << 62;

/// Where the kernel describes this process's control groups.
#[derive(Debug)]
pub(super) struct Cgroup {
    membership: PathBuf,
    mount:      PathBuf,
}

/// One line of `/proc/self/cgroup`.
#[derive(Debug, PartialEq, Eq)]
enum Membership<'a> {
    /// `0::/path`: the unified hierarchy.
    V2(&'a str),
    /// `n:memory:/path` (controllers may be listed together).
    V1Memory(&'a str),
}

impl<'a> Membership<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        let mut parts = line.splitn(3, ':');
        let (id, controllers, path) =
            (parts.next()?, parts.next()?, parts.next()?);
        if id == "0" && controllers.is_empty() {
            Some(Self::V2(path))
        } else if controllers.split(',').any(|c| c == "memory") {
            Some(Self::V1Memory(path))
        } else {
            None
        }
    }

    /// The limit files of this group and of every group above it.
    fn limit_files(&self, mount: &Path) -> Vec<PathBuf> {
        let (base, path, file) = match self {
            Self::V2(path) => (mount.to_owned(), *path, "memory.max"),
            Self::V1Memory(path) => {
                (
                    mount.join("memory"),
                    *path,
                    "memory.limit_in_bytes",
                )
            },
        };
        let mut dir = base.clone();
        // bounded: one entry per level of the group's path.
        let mut files = vec![dir.join(file)];
        for part in path.split('/').filter(|p| !p.is_empty() && *p != "..") {
            dir.push(part);
            files.push(dir.join(file));
        }
        files
    }

    /// A limit file's value; none when it states no limit.
    fn limit(&self, text: &str) -> Option<u64> {
        let text = text.trim();
        match self {
            Self::V2(_) if text == "max" => None,
            Self::V2(_) => text.parse().ok(),
            Self::V1Memory(_) => {
                text.parse().ok().filter(|&n| n < V1_UNLIMITED)
            },
        }
    }
}

impl Cgroup {
    /// The limit of this process's control groups, if any.
    pub(super) async fn limit() -> Result<Option<u64>, UndetectedMemory> {
        Self {
            membership: "/proc/self/cgroup".into(),
            mount:      "/sys/fs/cgroup".into(),
        }
        .read_limit()
        .await
    }

    async fn read_limit(&self) -> Result<Option<u64>, UndetectedMemory> {
        let Some(text) = Self::read(&self.membership).await? else {
            return Ok(None);
        };
        let mut least: Option<u64> = None;
        for membership in text.lines().filter_map(Membership::parse) {
            for file in membership.limit_files(&self.mount) {
                if let Some(limit) =
                    Self::read(&file).await?.and_then(|t| membership.limit(&t))
                {
                    least = Some(least.map_or(limit, |l| l.min(limit)));
                }
            }
        }
        Ok(least)
    }

    async fn read(path: &Path) -> Result<Option<String>, UndetectedMemory> {
        async_fs_io::read_string_bounded_if_exists(path, MAX_BYTES)
            .await
            .map_err(|e| UndetectedMemory(format!("{}: {e}", path.display())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn write(path: PathBuf, text: &str) {
        async_fs_io::ensure_dir(path.parent().unwrap())
            .await
            .unwrap();
        async_fs_io::write_bytes(path, text.as_bytes())
            .await
            .unwrap();
    }

    fn group(dir: &Path) -> Cgroup {
        Cgroup {
            membership: dir.join("proc-cgroup"),
            mount:      dir.join("sys"),
        }
    }

    #[test]
    fn parses_memberships() {
        assert_eq!(
            Membership::parse("0::/a/b"),
            Some(Membership::V2("/a/b"))
        );
        assert_eq!(
            Membership::parse("4:cpu,memory:/docker/x"),
            Some(Membership::V1Memory("/docker/x"))
        );
        assert_eq!(Membership::parse("3:cpu:/x"), None);
    }

    #[tokio::test]
    async fn the_least_limit_of_nested_v2_groups_counts() {
        let dir = tempfile::tempdir().unwrap();
        let g = group(dir.path());
        write(g.membership.clone(), "0::/outer/inner\n").await;
        write(g.mount.join("outer/memory.max"), "2147483648\n").await;
        write(g.mount.join("outer/inner/memory.max"), "max\n").await;
        assert_eq!(g.read_limit().await.unwrap(), Some(2 << 30));
    }

    #[tokio::test]
    async fn v1_unlimited_and_missing_files_are_no_limit() {
        let dir = tempfile::tempdir().unwrap();
        let g = group(dir.path());
        assert_eq!(g.read_limit().await.unwrap(), None);
        write(g.membership.clone(), "5:memory:/\n").await;
        write(
            g.mount.join("memory/memory.limit_in_bytes"),
            "9223372036854771712\n",
        )
        .await;
        assert_eq!(g.read_limit().await.unwrap(), None);
        write(
            g.mount.join("memory/memory.limit_in_bytes"),
            "536870912",
        )
        .await;
        assert_eq!(g.read_limit().await.unwrap(), Some(512 << 20));
    }
}
