//! Strongly typed identifiers for the M1 core models.
//!
//! Each identifier is a distinct newtype, so a [`HostProfileId`] cannot be
//! passed where a [`WorkspaceId`] is expected. String-backed identifiers are
//! non-empty opaque tokens and numeric identifiers are non-zero. Every
//! constructor, `FromStr` and serde decode path validates its input, and the
//! `generate` helpers only allocate fresh tokens: they never rewrite an
//! existing identifier.
//!
//! Display names, addresses, paths and tab positions are labels rather than
//! identities and must not be used as identifiers. Opaque identifiers from the
//! legacy models (for example `host-...` tokens) can be adopted unchanged via
//! `new` or `FromStr` when they satisfy the token rules below.

use std::collections::hash_map::RandomState;
use std::fmt;
use std::hash::{BuildHasher, Hasher};
use std::num::NonZeroU64;
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Maximum byte length accepted for a string-backed identifier.
pub const MAX_ID_LEN: usize = 256;

/// Why an identifier could not be created from a value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdError {
    /// A string identifier was empty or whitespace only.
    Empty { kind: &'static str },
    /// A string identifier had leading or trailing whitespace.
    SurroundingWhitespace { kind: &'static str },
    /// A string identifier contained whitespace or a control character.
    InvalidCharacter { kind: &'static str },
    /// A string identifier was longer than [`MAX_ID_LEN`] bytes.
    TooLong { kind: &'static str },
    /// A numeric identifier was zero.
    Zero { kind: &'static str },
    /// Text could not be parsed as a numeric identifier.
    InvalidNumber { kind: &'static str, input: String },
}

impl IdError {
    /// Human-readable name of the identifier kind that rejected the value.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Empty { kind }
            | Self::SurroundingWhitespace { kind }
            | Self::InvalidCharacter { kind }
            | Self::TooLong { kind }
            | Self::Zero { kind }
            | Self::InvalidNumber { kind, .. } => kind,
        }
    }
}

impl fmt::Display for IdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty { kind } => write!(f, "the {kind} must not be empty"),
            Self::SurroundingWhitespace { kind } => {
                write!(f, "the {kind} must not start or end with whitespace")
            }
            Self::InvalidCharacter { kind } => {
                write!(
                    f,
                    "the {kind} must not contain whitespace or control characters"
                )
            }
            Self::TooLong { kind } => write!(f, "the {kind} exceeds {MAX_ID_LEN} bytes"),
            Self::Zero { kind } => write!(f, "the {kind} must be non-zero"),
            Self::InvalidNumber { kind, input } => write!(f, "`{input}` is not a valid {kind}"),
        }
    }
}

impl std::error::Error for IdError {}

fn validate_token(kind: &'static str, value: &str) -> Result<(), IdError> {
    if value.trim().is_empty() {
        return Err(IdError::Empty { kind });
    }
    if value.len() > MAX_ID_LEN {
        return Err(IdError::TooLong { kind });
    }
    if value.trim() != value {
        return Err(IdError::SurroundingWhitespace { kind });
    }
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(IdError::InvalidCharacter { kind });
    }
    Ok(())
}

fn process_nonce() -> u64 {
    static NONCE: OnceLock<u64> = OnceLock::new();
    *NONCE.get_or_init(|| RandomState::new().build_hasher().finish())
}

fn fresh_token(prefix: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
    format!(
        "{prefix}-{nanos:x}-{:x}-{sequence:x}-{:x}",
        std::process::id(),
        process_nonce(),
    )
}

macro_rules! string_id {
    ($(#[$meta:meta])* $name:ident, $kind:literal, $prefix:literal) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(transparent)]
        pub struct $name(String);

        impl $name {
            /// Creates an identifier from `value`, rejecting empty, padded,
            /// whitespace-containing or over-long tokens.
            pub fn new(value: impl Into<String>) -> Result<Self, IdError> {
                let value = value.into();
                validate_token($kind, &value)?;
                Ok(Self(value))
            }

            /// Generates a fresh opaque identifier.
            ///
            /// An atomic sequence makes values unique within this process;
            /// the process id and a per-process random nonce avoid collisions
            /// with other processes. Once generated the value never changes.
            /// The textual shape of generated tokens is not a contract.
            pub fn generate() -> Self {
                Self(fresh_token($prefix))
            }

            /// Borrows the token as a string slice.
            pub fn as_str(&self) -> &str {
                &self.0
            }

            /// Consumes the identifier and returns its owned token.
            pub fn into_string(self) -> String {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                self.as_str()
            }
        }

        impl FromStr for $name {
            type Err = IdError;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Self::new(value)
            }
        }

        impl TryFrom<String> for $name {
            type Error = IdError;

            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl TryFrom<&str> for $name {
            type Error = IdError;

            fn try_from(value: &str) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let value = String::deserialize(deserializer)?;
                Self::new(value).map_err(serde::de::Error::custom)
            }
        }
    };
}

string_id!(
    /// Identifies one persisted, non-secret server profile.
    HostProfileId,
    "host profile id",
    "host"
);

string_id!(
    /// Identifies one explicitly opened SSH workspace, the runtime owner of
    /// its connections, channels and tasks.
    WorkspaceId,
    "workspace id",
    "ws"
);

string_id!(
    /// Identifies one terminal, exec, SFTP or forwarding channel opened by a
    /// workspace. It is an opaque token, not a raw SSH channel number.
    ChannelId,
    "channel id",
    "chan"
);

string_id!(
    /// Identifies one local shell session; it is independent of SSH
    /// connection generations.
    LocalSessionId,
    "local session id",
    "local"
);

string_id!(
    /// Identifies one settings write or other user-visible business
    /// operation, for example the single target of a cancellation request.
    OperationId,
    "operation id",
    "op"
);

macro_rules! numeric_id {
    ($(#[$meta:meta])* $name:ident, $kind:literal) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(transparent)]
        pub struct $name(NonZeroU64);

        impl $name {
            /// Creates an identifier from a non-zero value.
            pub fn new(value: u64) -> Result<Self, IdError> {
                NonZeroU64::new(value)
                    .map(Self)
                    .ok_or(IdError::Zero { kind: $kind })
            }

            /// Returns the underlying non-zero value.
            pub fn get(self) -> u64 {
                self.0.get()
            }

            /// Returns the next value, or `None` when the counter is exhausted.
            pub fn checked_next(self) -> Option<Self> {
                self.0.checked_add(1).map(Self)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.get())
            }
        }

        impl FromStr for $name {
            type Err = IdError;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                let parsed = value.parse::<u64>().map_err(|_| IdError::InvalidNumber {
                    kind: $kind,
                    input: value.to_string(),
                })?;
                Self::new(parsed)
            }
        }

        impl TryFrom<u64> for $name {
            type Error = IdError;

            fn try_from(value: u64) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_u64(self.get())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let value = u64::deserialize(deserializer)?;
                Self::new(value).map_err(serde::de::Error::custom)
            }
        }
    };
}

numeric_id!(
    /// Counts successful connection establishments for one [`WorkspaceId`].
    /// The first connection uses [`ConnectionGeneration::FIRST`]; every
    /// reconnect advances the generation and invalidates earlier snapshots.
    ConnectionGeneration,
    "connection generation"
);

numeric_id!(
    /// Correlates one asynchronous request with its callbacks.
    RequestId,
    "request id"
);

impl ConnectionGeneration {
    /// The generation of the first successful connection (1).
    pub const FIRST: Self = Self(NonZeroU64::MIN);
    /// The largest representable generation.
    pub const MAX: Self = Self(NonZeroU64::MAX);
}

impl RequestId {
    /// Allocates the next process-wide request identifier.
    ///
    /// The shared sequence starts at 1. It is suitable for correlating
    /// in-memory callbacks; identifiers that are decoded from a snapshot are
    /// kept as decoded and are never regenerated.
    pub fn generate() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        loop {
            let next = NEXT.fetch_add(1, Ordering::Relaxed);
            if let Some(value) = NonZeroU64::new(next) {
                return Self(value);
            }
        }
    }
}
