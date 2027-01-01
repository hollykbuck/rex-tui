//! Local previews that are off until someone turns them on in Settings → Experimental.
//!
//! Every experimental flag in [`ExperimentalConfig`] has a checked [`FlagDeclaration`] in
//! [`FLAGS`] naming its owner, purpose, literal `remove_by` date (`YYYY-MM-DD`), local opt-in
//! scope, promotion authority, and exit evidence. The unit tests enforce complete coverage,
//! valid dates, and non-expiration so no experimental flag outlives its decision date silently.
use serde::{Deserialize, Serialize};

/// Checked lifecycle declaration for a local experimental flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlagDeclaration {
    /// JSON field name under `experimental` in `workspace.json`.
    pub field: &'static str,
    /// Fully qualified settings key (`experimental.<field>`).
    pub key: &'static str,
    /// Owner responsible for the promote-or-remove decision.
    pub owner: &'static str,
    /// Short statement of what the flag gates.
    pub purpose: &'static str,
    /// Literal UTC decision date (`YYYY-MM-DD`) by which the flag must be promoted or removed.
    pub remove_by: &'static str,
    /// Default value for new and unconfigured installs (always `false` for experimental flags).
    pub default_enabled: bool,
    /// Who may toggle the flag locally on their own machine.
    pub local_opt_in: &'static str,
    /// Who may approve promoting the feature to permanent/default-on on recorded evidence.
    pub promotion_authority: &'static str,
    /// Document recording the promotion criteria and evidence ledger.
    pub evidence_doc: &'static str,
}

/// Checked declarations for every field on [`ExperimentalConfig`].
pub const FLAGS: &[FlagDeclaration] = &[FlagDeclaration {
    field: "multi_server_workspaces",
    key: "experimental.multi_server_workspaces",
    owner: "shuv1337",
    purpose: "Named multi-server workspaces, canvas drops, and cross-host pinned tabs (#250).",
    remove_by: "2027-02-01",
    default_enabled: false,
    local_opt_in: "any user via Settings -> Experimental (local workspace.json only)",
    promotion_authority: "shuv1337 (owner sign-off on recorded evidence)",
    evidence_doc: "docs/tui-configuration.md",
}];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExperimentalConfig {
    /// Side-by-side slots for sessions from different Rex servers, and tabs pinned across
    /// hosts. Saved pins stay on disk while this is off.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub multi_server_workspaces: bool,
}

impl ExperimentalConfig {
    pub fn is_default(&self) -> bool {
        !self.multi_server_workspaces
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn parse_ymd(date: &str) -> Option<(i32, u32, u32)> {
        let bytes = date.as_bytes();
        if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
            return None;
        }
        let year: i32 = date[0..4].parse().ok()?;
        let month: u32 = date[5..7].parse().ok()?;
        let day: u32 = date[8..10].parse().ok()?;
        if !(1..=12).contains(&month) {
            return None;
        }
        let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
        let max_day = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => return None,
        };
        (1..=max_day).contains(&day).then_some((year, month, day))
    }

    /// UTC calendar date from Unix timestamp (Howard Hinnant's civil-from-days algorithm).
    fn utc_ymd(secs: u64) -> (i32, u32, u32) {
        let z = (secs / 86_400) as i64 + 719_468;
        let era = z.div_euclid(146_097);
        let doe = (z - era * 146_097) as u64;
        let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe as i64 + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = y + i64::from(m <= 2);
        (year as i32, m as u32, d as u32)
    }

    #[test]
    fn every_experimental_flag_has_a_checked_owner_and_live_removal_date() {
        let all_on = ExperimentalConfig {
            multi_server_workspaces: true,
        };
        let serialized = serde_json::to_value(&all_on).unwrap();
        let config_fields: BTreeSet<&str> = serialized
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mut declared = BTreeSet::new();
        let today = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| utc_ymd(d.as_secs()))
            .unwrap_or((1970, 1, 1));

        for flag in FLAGS {
            assert!(
                declared.insert(flag.field),
                "duplicate experimental flag declaration: {}",
                flag.field
            );
            assert_eq!(flag.key, format!("experimental.{}", flag.field));
            assert!(
                !flag.owner.trim().is_empty(),
                "missing owner for {}",
                flag.key
            );
            assert!(
                !flag.purpose.trim().is_empty(),
                "missing purpose for {}",
                flag.key
            );
            assert!(
                !flag.default_enabled,
                "experimental flag {} must default to false",
                flag.key
            );
            assert!(
                !flag.local_opt_in.trim().is_empty()
                    && !flag.promotion_authority.trim().is_empty()
                    && !flag.evidence_doc.trim().is_empty(),
                "incomplete governance metadata for {}",
                flag.key
            );
            let remove_by = parse_ymd(flag.remove_by).unwrap_or_else(|| {
                panic!(
                    "experimental flag {} must declare a literal YYYY-MM-DD remove_by date, got {:?}",
                    flag.key, flag.remove_by
                )
            });
            assert!(
                today < remove_by,
                "experimental flag {} owned by {} expired on {} (today is {:04}-{:02}-{:02}): promote it with recorded evidence or remove the flag",
                flag.key,
                flag.owner,
                flag.remove_by,
                today.0,
                today.1,
                today.2
            );
        }

        assert_eq!(
            declared, config_fields,
            "ExperimentalConfig fields and experimental::FLAGS declarations must match 1:1"
        );
        assert!(ExperimentalConfig::default().is_default());
    }
}
