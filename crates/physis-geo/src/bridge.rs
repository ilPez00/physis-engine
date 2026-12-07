//! Validated identity boundary shared by producers and the canonical fold.

use crate::GeoObservation;

/// Stable namespaced ID. Position, label and report sequence are not identity.
pub fn subject_key(provider: &str, layer: &str, native_id: &str) -> Result<String, String> {
    for segment in [provider, layer] {
        if segment.len() > 64
            || !segment
                .bytes()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            || !segment
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
        {
            return Err(
                "provider/layer must be 1..=64 ASCII namespace characters, starting alphanumeric"
                    .into(),
            );
        }
    }
    if native_id.is_empty()
        || native_id.len() > 512
        || native_id.trim() != native_id
        || native_id.chars().any(char::is_control)
    {
        return Err(
            "native ID must be 1..=512 bytes without controls or surrounding whitespace".into(),
        );
    }
    Ok(format!("geo:{provider}:{layer}:{native_id}"))
}

/// Validate a typed report before it becomes a canonical object.
pub fn canonical_subject(provider: &str, report: &GeoObservation) -> Result<String, String> {
    let subject = subject_key(provider, &report.layer, &report.id)?;
    if !report.lat.is_finite()
        || !report.lon.is_finite()
        || !(-90.0..=90.0).contains(&report.lat)
        || !(-180.0..=180.0).contains(&report.lon)
    {
        return Err("geo coordinates are non-finite or out of range".into());
    }
    if report.observed_at.len() > 64
        || chrono::DateTime::parse_from_rfc3339(&report.observed_at).is_err()
    {
        return Err("geo observation time must be RFC3339".into());
    }
    if report
        .label
        .as_ref()
        .is_some_and(|label| label.len() > 1024)
    {
        return Err("geo label exceeds 1024 bytes".into());
    }
    Ok(subject)
}
