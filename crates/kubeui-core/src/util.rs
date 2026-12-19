//! Small helpers shared by the mapping layer. All pure functions, all tested.

use chrono::{DateTime, Utc};
use k8s_openapi::apimachinery::pkg::apis::meta::v1::Time;

use crate::error::{Error, Result};

/// Convert a Kubernetes timestamp into a UTC datetime.
pub fn k8s_time(t: Option<&Time>) -> Option<DateTime<Utc>> {
    let stamp = t?;
    // jiff timestamps display as RFC3339, which chrono parses directly.
    DateTime::parse_from_rfc3339(&stamp.0.to_string())
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

/// Kubernetes age string, kubectl style: `310d`, `5h12m`, `42s`.
pub fn format_age(created: Option<DateTime<Utc>>, now: DateTime<Utc>) -> (String, i64) {
    let Some(created) = created else {
        return ("-".to_string(), 0);
    };
    let secs = (now - created).num_seconds().max(0);
    (format_duration(secs), secs)
}

/// Format a positive number of seconds the way kubectl prints object age.
pub fn format_duration(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        return format!("{secs}s");
    }
    let minutes = secs / 60;
    if minutes < 60 {
        return format!("{minutes}m");
    }
    let hours = minutes / 60;
    if hours < 24 {
        let rem = minutes % 60;
        return if rem == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h{rem}m")
        };
    }
    let days = hours / 24;
    let rem = hours % 24;
    if rem == 0 {
        format!("{days}d")
    } else {
        format!("{days}d{rem}h")
    }
}

/// Parse a CPU quantity into millicores. `250m` -> 250, `2` -> 2000.
pub fn parse_cpu_millis(q: &str) -> Option<i64> {
    let q = q.trim();
    if q.is_empty() {
        return None;
    }
    let (num, suffix) = split_suffix(q);
    let value: f64 = num.parse().ok()?;
    let millis = match suffix {
        "n" => value / 1_000_000.0,
        "u" | "µ" => value / 1_000.0,
        "m" => value,
        "" => value * 1_000.0,
        _ => return None,
    };
    Some(millis.round() as i64)
}

/// Parse a memory/storage quantity into bytes. Handles both `Ki` and `K` forms.
pub fn parse_bytes(q: &str) -> Option<u64> {
    let q = q.trim();
    if q.is_empty() {
        return None;
    }
    let (num, suffix) = split_suffix(q);
    let value: f64 = num.parse().ok()?;
    let mult: f64 = match suffix {
        "" => 1.0,
        "Ki" => 1024.0,
        "Mi" => 1024.0 * 1024.0,
        "Gi" => 1024.0 * 1024.0 * 1024.0,
        "Ti" => 1024.0f64.powi(4),
        "Pi" => 1024.0f64.powi(5),
        "Ei" => 1024.0f64.powi(6),
        "n" => 1e-9,
        "u" | "µ" => 1e-6,
        "m" => 1e-3,
        "k" | "K" => 1e3,
        "M" => 1e6,
        "G" => 1e9,
        "T" => 1e12,
        "P" => 1e15,
        "E" => 1e18,
        _ => return None,
    };
    Some((value * mult).round().max(0.0) as u64)
}

fn split_suffix(q: &str) -> (&str, &str) {
    let idx = q
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+' || c == 'e' || c == 'E'))
        .unwrap_or(q.len());
    (&q[..idx], &q[idx..])
}

/// Namespaces are DNS labels.
pub fn validate_namespace(ns: &str) -> Result<()> {
    if ns.is_empty() || ns.len() > 63 {
        return Err(Error::BadRequest("namespace must be 1-63 characters".into()));
    }
    if ns.starts_with('-') || ns.ends_with('-') {
        return Err(Error::BadRequest("namespace cannot start or end with '-'".into()));
    }
    if !ns
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(Error::BadRequest(
            "namespace may only contain lowercase letters, digits and '-'".into(),
        ));
    }
    Ok(())
}

/// Pod names are DNS subdomains.
pub fn validate_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 253 {
        return Err(Error::BadRequest("name must be 1-253 characters".into()));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
    {
        return Err(Error::BadRequest(
            "name may only contain lowercase letters, digits, '-' and '.'".into(),
        ));
    }
    if name.starts_with('-')
        || name.ends_with('-')
        || name.starts_with('.')
        || name.ends_with('.')
    {
        return Err(Error::BadRequest("name has an invalid edge character".into()));
    }
    Ok(())
}

/// Percentage helper that never divides by zero.
pub fn percent(used: u64, capacity: u64) -> Option<f64> {
    if capacity == 0 {
        return None;
    }
    Some(((used as f64 / capacity as f64) * 100.0 * 10.0).round() / 10.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_quantities() {
        assert_eq!(parse_cpu_millis("250m"), Some(250));
        assert_eq!(parse_cpu_millis("2"), Some(2000));
        assert_eq!(parse_cpu_millis("1.5"), Some(1500));
        assert_eq!(parse_cpu_millis("1830m"), Some(1830));
        assert_eq!(parse_cpu_millis("100000000n"), Some(100));
        assert_eq!(parse_cpu_millis(""), None);
    }

    #[test]
    fn memory_quantities() {
        assert_eq!(parse_bytes("9650140Ki"), Some(9650140 * 1024));
        assert_eq!(parse_bytes("512Mi"), Some(512 * 1024 * 1024));
        assert_eq!(parse_bytes("1Gi"), Some(1024 * 1024 * 1024));
        assert_eq!(parse_bytes("1G"), Some(1_000_000_000));
        assert_eq!(parse_bytes("129e6"), Some(129_000_000));
        assert_eq!(parse_bytes("1.5Gi"), Some((1.5 * 1024.0 * 1024.0 * 1024.0) as u64));
    }

    #[test]
    fn ages() {
        assert_eq!(format_duration(0), "0s");
        assert_eq!(format_duration(42), "42s");
        assert_eq!(format_duration(90), "1m");
        assert_eq!(format_duration(3600), "1h");
        assert_eq!(format_duration(3900), "1h5m");
        assert_eq!(format_duration(86_400), "1d");
        assert_eq!(format_duration(90_000), "1d1h");
    }

    #[test]
    fn names() {
        assert!(validate_namespace("kube-system").is_ok());
        assert!(validate_namespace("Kube-System").is_err());
        assert!(validate_namespace("").is_err());
        assert!(validate_name("playnext-frontend-694bf85878-m7ql7").is_ok());
        assert!(validate_name("../etc").is_err());
        assert!(validate_name("bad name").is_err());
    }

    #[test]
    fn percentages() {
        assert_eq!(percent(50, 100), Some(50.0));
        assert_eq!(percent(1, 0), None);
    }
}
