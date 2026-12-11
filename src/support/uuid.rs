//! Random v4 UUIDs for trace, report and batch ids (`Rocketeers\Laravel\Ingest\Uuid`).

use std::sync::LazyLock;

use regex::Regex;

static VALID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i-u)^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$").expect("valid uuid pattern")
});

/// A random version 4 UUID in its canonical lower-case form.
pub fn v4() -> String {
    let mut bytes = [0u8; 16];
    fill_random(&mut bytes);
    bytes[6] = (bytes[6] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;

    let hex = hex::encode(bytes);

    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Whether `value` is a UUID of any version, in either case.
pub fn is_valid(value: &str) -> bool {
    VALID.is_match(value)
}

/// A uniformly distributed number from 0 to 1.
pub fn random_unit() -> f64 {
    let mut bytes = [0u8; 8];
    fill_random(&mut bytes);

    (u64::from_le_bytes(bytes) >> 11) as f64 / (1u64 << 53) as f64
}

pub(crate) fn fill_random(bytes: &mut [u8]) {
    if getrandom::fill(bytes).is_err() {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();

        for (index, byte) in bytes.iter_mut().enumerate() {
            *byte = (seed >> ((index % 16) * 8)) as u8 ^ (index as u8).wrapping_mul(31);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_version_four_uuids() {
        let id = v4();

        assert!(is_valid(&id));
        assert_eq!(&id[14..15], "4");
        assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"));
        assert_ne!(v4(), id);
    }

    #[test]
    fn random_units_stay_within_bounds() {
        for _ in 0..1000 {
            let value = random_unit();
            assert!((0.0..1.0).contains(&value));
        }
    }
}
