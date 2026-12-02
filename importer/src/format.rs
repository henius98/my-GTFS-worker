use std::borrow::Cow;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ColumnFormatter {
  None,
  GtfsTime,
}

impl ColumnFormatter {
  pub(crate) fn for_column(table_name: &str, column_name: &str) -> Self {
    if table_name.eq_ignore_ascii_case("stop_times") && (column_name.eq_ignore_ascii_case("arrival_time") || column_name.eq_ignore_ascii_case("departure_time")) {
      return Self::GtfsTime;
    }
    if table_name.eq_ignore_ascii_case("frequencies") && (column_name.eq_ignore_ascii_case("start_time") || column_name.eq_ignore_ascii_case("end_time")) {
      return Self::GtfsTime;
    }
    Self::None
  }

  pub(crate) fn format<'a>(self, value: &'a str) -> Cow<'a, str> {
    match self {
      Self::None => Cow::Borrowed(value),
      Self::GtfsTime => format_gtfs_time(value),
    }
  }
}

struct GtfsTimeParts<'a> {
  trimmed: &'a str,
  hours: &'a str,
  minutes: u8,
  seconds: u8,
  is_padded: bool,
}

fn parse_gtfs_time_parts(value: &str) -> Option<GtfsTimeParts<'_>> {
  let trimmed = value.trim();
  let mut parts = trimmed.split(':');
  let (Some(hours), Some(minutes_str), Some(seconds_str), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
    return None;
  };
  if hours.is_empty()
    || minutes_str.is_empty()
    || seconds_str.is_empty()
    || minutes_str.len() > 2
    || seconds_str.len() > 2
    || !hours.bytes().all(|byte| byte.is_ascii_digit())
    || !minutes_str.bytes().all(|byte| byte.is_ascii_digit())
    || !seconds_str.bytes().all(|byte| byte.is_ascii_digit())
  {
    return None;
  }
  let minutes = minutes_str.parse::<u8>().ok()?;
  let seconds = seconds_str.parse::<u8>().ok()?;
  if minutes >= 60 || seconds >= 60 {
    return None;
  }
  let is_padded = hours.len() >= 2 && minutes_str.len() == 2 && seconds_str.len() == 2;
  Some(GtfsTimeParts { trimmed, hours, minutes, seconds, is_padded })
}

/// Parses a valid GTFS time (`H:MM:SS` or `HH:MM:SS`, including hours >= 24) into total seconds.
pub(crate) fn parse_gtfs_time_secs(value: &str) -> Option<u32> {
  let parts = parse_gtfs_time_parts(value)?;
  parts.hours.parse::<u32>().ok()?.checked_mul(3600)?.checked_add(u32::from(parts.minutes) * 60 + u32::from(parts.seconds))
}

/// Formats total seconds as zero-padded `HH:MM:SS` (supporting hours >= 24).
pub(crate) fn format_gtfs_time_secs(total_secs: u32) -> String {
  let hours = total_secs / 3600;
  let minutes = (total_secs % 3600) / 60;
  let seconds = total_secs % 60;
  format!("{hours:02}:{minutes:02}:{seconds:02}")
}

/// Normalizes GTFS time values (`H:MM:SS` or `HH:MM:SS`, including hours >= 24)
/// to zero-padded `HH:MM:SS` so SQLite lexicographical comparisons and sorting
/// match chronological order. Returns non-time or malformed values unchanged.
pub(crate) fn format_gtfs_time(value: &str) -> Cow<'_, str> {
  let Some(parts) = parse_gtfs_time_parts(value) else {
    return Cow::Borrowed(value);
  };
  if parts.is_padded {
    return Cow::Borrowed(parts.trimmed);
  }
  if parts.hours.len() == 1 {
    Cow::Owned(format!("0{}:{:02}:{:02}", parts.hours, parts.minutes, parts.seconds))
  } else {
    Cow::Owned(format!("{}:{:02}:{:02}", parts.hours, parts.minutes, parts.seconds))
  }
}

#[cfg(test)]
#[path = "../../test/unit/importer/format.rs"]
mod tests;
