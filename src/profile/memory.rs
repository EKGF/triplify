//! How much memory the column profiles of one run may take together.

use {
    super::system::SystemMemory,
    std::{fmt, num::NonZeroU64, str::FromStr},
};

const MIB: u64 = 1 << 20;

/// The memory budget shared by every column profile of a run.
///
/// The budget covers the expensive measures only: distinct values (and with
/// them the most frequent value) and the numeric values kept for quartiles.
/// The other measures take a fixed few hundred bytes per column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProfileMemory {
    bytes: NonZeroU64,
}

/// Not a usable [`ProfileMemory`].
#[derive(Debug, thiserror::Error)]
pub enum InvalidProfileMemory {
    #[error("not a positive number of MiB: {0}")]
    Number(#[from] std::num::ParseIntError),
    #[error("0 MiB leaves no memory to profile in; use --no-profile instead")]
    Zero,
}

impl ProfileMemory {
    /// The share of the memory available to the process that profiles take
    /// by default: a quarter. The budget counts memory as returned as soon
    /// as a column is told to drop a measure, which it does at its next
    /// value, so for a moment profiles can hold up to twice the budget;
    /// the rest is the readers', the writer's and `--canonical`'s.
    pub const SHARE_DIVISOR: u64 = 4;

    /// A budget of exactly this many bytes.
    pub fn from_bytes(bytes: NonZeroU64) -> Self { Self { bytes } }

    /// A budget of this many MiB.
    pub fn from_mib(mebibytes: NonZeroU64) -> Self {
        Self {
            bytes: mebibytes.saturating_mul(NonZeroU64::new(MIB).unwrap()),
        }
    }

    /// The default budget: [`Self::SHARE_DIVISOR`]th of the memory this
    /// process may use, the cgroup limit on Linux when there is one, and
    /// physical memory otherwise.
    pub async fn detect() -> Result<Self, UndetectedMemory> {
        let total = SystemMemory::detect().await?;
        let share = (total.bytes().get() / Self::SHARE_DIVISOR).max(MIB);
        Ok(Self::from_bytes(NonZeroU64::new(share).unwrap()))
    }

    pub fn bytes(self) -> NonZeroU64 { self.bytes }
}

/// The memory available to this process could not be determined.
#[derive(Debug, thiserror::Error)]
#[error(
    "cannot determine how much memory this system has ({0}); pass \
     --profile-memory or --no-profile"
)]
pub struct UndetectedMemory(pub(super) String);

impl FromStr for ProfileMemory {
    type Err = InvalidProfileMemory;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mib: u64 = s.parse()?;
        NonZeroU64::new(mib)
            .map(Self::from_mib)
            .ok_or(InvalidProfileMemory::Zero)
    }
}

impl fmt::Display for ProfileMemory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} MiB", self.bytes.get() / MIB)
    }
}

/// Whether and within which budget a run profiles its columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Profiling {
    /// No column profiles (`--no-profile`).
    Off,
    /// Profile within [`ProfileMemory::detect`]'s budget.
    #[default]
    Detected,
    /// Profile within this budget (`--profile-memory`).
    Within(ProfileMemory),
}

impl Profiling {
    /// The budget to profile within, detected now if need be; none when
    /// profiling is off.
    pub async fn budget(
        self,
    ) -> Result<Option<ProfileMemory>, UndetectedMemory> {
        match self {
            Self::Off => Ok(None),
            Self::Detected => ProfileMemory::detect().await.map(Some),
            Self::Within(memory) => Ok(Some(memory)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mebibytes_and_refuses_zero() {
        let m: ProfileMemory = "3".parse().unwrap();
        assert_eq!(m.bytes().get(), 3 * MIB);
        assert_eq!(m.to_string(), "3 MiB");
        assert!(matches!(
            "0".parse::<ProfileMemory>(),
            Err(InvalidProfileMemory::Zero)
        ));
        assert!("x".parse::<ProfileMemory>().is_err());
    }

    #[tokio::test]
    async fn detects_a_share_of_this_machine() {
        let total = SystemMemory::detect().await.unwrap();
        let m = ProfileMemory::detect().await.unwrap();
        assert_eq!(
            m.bytes().get(),
            total.bytes().get() / ProfileMemory::SHARE_DIVISOR
        );
    }
}
