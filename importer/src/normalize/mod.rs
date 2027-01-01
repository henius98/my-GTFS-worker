mod rapid_rail_kl;

use crate::error::ProcessorError;
use crate::feed::is_ignored_archive_entry;
use std::collections::HashMap;
use std::io::{self, Read, Seek, Write};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const RAPID_RAIL_KL_PROVIDER: &str = "rapid-rail-kl";
const RAPID_RAIL_KL_NORM_VERSION: &str = "norm-v1";
const VERSION_SEPARATOR: char = '+';

pub(super) enum RowSlot {
  Other(Vec<String>),
  GroupMarker(String),
}

pub(super) type IndexedRow = (usize, Vec<String>);
pub(super) type PartitionedRows = (Vec<RowSlot>, HashMap<String, Vec<IndexedRow>>);

pub(super) fn normalize_header(header: &str) -> &str {
  header.trim().trim_start_matches('\u{feff}').trim()
}

pub(super) fn header_index(headers: &csv::StringRecord, name: &str) -> Option<usize> {
  headers.iter().position(|header| normalize_header(header).eq_ignore_ascii_case(name))
}

pub(super) fn clean_headers(headers: &csv::StringRecord) -> Vec<String> {
  headers.iter().enumerate().map(|(index, header)| if index == 0 { header.trim_start_matches('\u{feff}').to_owned() } else { header.to_owned() }).collect()
}

pub(super) fn record_to_vec(record: &csv::StringRecord) -> Vec<String> {
  record.iter().map(str::to_owned).collect()
}

pub(super) fn write_csv(headers: &[String], rows: &[Vec<String>]) -> Result<Vec<u8>, ProcessorError> {
  let mut writer = csv::WriterBuilder::new().from_writer(Vec::new());
  writer.write_record(headers)?;
  for row in rows {
    writer.write_record(row)?;
  }
  writer.flush()?;
  writer.into_inner().map_err(|error| error.into_error().into())
}

pub(super) fn partition_target_rows<R: Read>(reader: &mut csv::Reader<R>, key_idx: usize, is_target: impl Fn(&str) -> bool) -> Result<PartitionedRows, ProcessorError> {
  let mut slots = Vec::new();
  let mut groups: HashMap<String, Vec<IndexedRow>> = HashMap::new();
  for (row_order, record) in reader.records().enumerate() {
    let record = record?;
    let fields = record_to_vec(&record);
    let key = fields.get(key_idx).map(|value| value.trim()).unwrap_or("");
    if is_target(key) {
      let entry = groups.entry(key.to_owned()).or_insert_with(|| {
        slots.push(RowSlot::GroupMarker(key.to_owned()));
        Vec::new()
      });
      entry.push((row_order, fields));
    } else {
      slots.push(RowSlot::Other(fields));
    }
  }
  Ok((slots, groups))
}

pub(super) fn reassemble_rows(slots: Vec<RowSlot>, mut groups: HashMap<String, Vec<Vec<String>>>) -> Vec<Vec<String>> {
  let mut output = Vec::new();
  for slot in slots {
    match slot {
      RowSlot::Other(fields) => output.push(fields),
      RowSlot::GroupMarker(key) => {
        if let Some(rows) = groups.remove(&key) {
          output.extend(rows);
        }
      }
    }
  }
  output
}

pub(super) fn sort_rows_by_sequence(rows: &mut [IndexedRow], seq_idx: usize) {
  rows.sort_by_key(|(original_idx, fields)| (fields.get(seq_idx).and_then(|value| value.trim().parse::<i64>().ok()).unwrap_or(i64::MAX), *original_idx));
}

fn discover_target_entries<R: Read + Seek>(archive: &mut ZipArchive<R>, targets: &[&'static str]) -> Result<HashMap<&'static str, String>, ProcessorError> {
  let mut found = HashMap::new();
  for index in 0..archive.len() {
    let entry = archive.by_index_raw(index)?;
    let name = entry.name()?.into_owned();
    if is_ignored_archive_entry(&name) {
      continue;
    }
    let base_name = name.rsplit('/').next().unwrap_or("");
    for &target in targets {
      if base_name == target {
        found.entry(target).or_insert_with(|| name.clone());
        break;
      }
    }
  }
  Ok(found)
}

fn read_bounded_entry<R: Read + Seek>(archive: &mut ZipArchive<R>, entry_name: &str, remaining_budget: &mut u64, max_uncompressed_bytes: u64) -> Result<Vec<u8>, ProcessorError> {
  let entry = archive.by_name(entry_name)?;
  let declared_size = entry.size();
  if declared_size > *remaining_budget {
    return Err(
      io::Error::new(
        io::ErrorKind::InvalidData,
        format!("GTFS normalization entry {entry_name} declares {declared_size} uncompressed bytes, exceeding the configured {max_uncompressed_bytes}-byte limit"),
      )
      .into(),
    );
  }
  let mut limited = entry.take(declared_size.saturating_add(1));
  let mut bytes = Vec::with_capacity(usize::try_from(declared_size).unwrap_or(0));
  limited.read_to_end(&mut bytes)?;
  let actual_size = u64::try_from(bytes.len()).map_err(|_| io::Error::other("entry length overflowed u64"))?;
  if actual_size != declared_size {
    return Err(io::Error::new(io::ErrorKind::InvalidData, format!("GTFS normalization entry {entry_name} expanded to {actual_size} bytes instead of its declared {declared_size} bytes")).into());
  }
  *remaining_budget = remaining_budget.saturating_sub(actual_size);
  Ok(bytes)
}

fn rewrite_zip_archive<R: Read + Seek, W: Write + Seek>(archive: &mut ZipArchive<R>, writer: W, mut replacements: HashMap<String, Vec<u8>>) -> Result<(), ProcessorError> {
  let mut zip_writer = ZipWriter::new(writer);
  let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
  for index in 0..archive.len() {
    let entry = archive.by_index_raw(index)?;
    let entry_name = entry.name()?.into_owned();
    if let Some(updated_bytes) = replacements.remove(&entry_name) {
      drop(entry);
      zip_writer.start_file(&entry_name, options)?;
      zip_writer.write_all(&updated_bytes)?;
    } else {
      zip_writer.raw_copy_file(entry)?;
    }
  }
  zip_writer.finish()?;
  Ok(())
}

pub(crate) fn normalization_version(provider_name: &str) -> Option<&'static str> {
  provider_name.eq_ignore_ascii_case(RAPID_RAIL_KL_PROVIDER).then_some(RAPID_RAIL_KL_NORM_VERSION)
}

pub(crate) fn needs_provider_normalization(provider_name: &str) -> bool {
  normalization_version(provider_name).is_some()
}

pub(crate) fn strip_etag_version<'a>(stored: &'a str, expected_version: &str) -> Option<&'a str> {
  let (raw_etag, stored_version) = stored.rsplit_once(VERSION_SEPARATOR)?;
  (stored_version == expected_version && !raw_etag.is_empty()).then_some(raw_etag)
}

pub(crate) fn tag_etag_version(raw_etag: &str, version: &str) -> String {
  format!("{raw_etag}{VERSION_SEPARATOR}{version}")
}

pub(crate) fn dataset_version_tag(provider_name: &str) -> Option<String> {
  let norm = normalization_version(provider_name);
  let schema = crate::schema::SchemaCatalog::provider_schema_hash(provider_name);
  match (norm, schema) {
    (Some(n), Some(s)) => Some(format!("{n}-s{s}")),
    (Some(n), None) => Some(n.to_owned()),
    (None, Some(s)) => Some(format!("s{s}")),
    (None, None) => None,
  }
}

/// Returns the HTTP `If-None-Match` ETag to send for a provider.
///
/// Only a stored version tagged with the current normalization and schema
/// version enables conditional 304 skips; older or changed tags force one
/// unconditional fetch so the database picks up schema or normalizer updates.
pub(crate) fn conditional_etag<'a>(provider_name: &str, stored_etag: &'a str) -> Option<&'a str> {
  if stored_etag.is_empty() {
    return None;
  }
  let Some(version) = dataset_version_tag(provider_name) else {
    return Some(stored_etag);
  };
  strip_etag_version(stored_etag, &version)
}

/// Tags a non-empty remote ETag with the provider's normalization and schema
/// version so future updates trigger a one-time re-sync without breaking 304 caching.
pub(crate) fn versioned_dataset_etag(provider_name: &str, remote_etag: &str) -> String {
  if remote_etag.is_empty() {
    return String::new();
  }
  match dataset_version_tag(provider_name) {
    Some(version) => tag_etag_version(remote_etag, &version),
    None => remote_etag.to_owned(),
  }
}

/// Normalizes a provider's GTFS ZIP archive when upstream corrections apply.
///
/// Returns `Ok(true)` if `writer` received a normalized ZIP archive, or `Ok(false)`
/// when no changes were required (for non-target providers or already-normalized feeds).
pub(crate) fn normalize_provider_zip<R: Read + Seek, W: Write + Seek>(
  provider_name: &str,
  reader: R,
  writer: W,
  max_uncompressed_bytes: u64,
  max_archive_entries: usize,
) -> Result<bool, ProcessorError> {
  if !needs_provider_normalization(provider_name) {
    return Ok(false);
  }

  let mut archive = ZipArchive::new(reader)?;
  if archive.len() > max_archive_entries {
    return Err(io::Error::new(io::ErrorKind::InvalidData, format!("feed contains {} archive entries, exceeding the configured maximum of {max_archive_entries}", archive.len())).into());
  }

  let targets = discover_target_entries(&mut archive, rapid_rail_kl::TARGET_FILES)?;
  if targets.is_empty() {
    return Ok(false);
  }

  let mut remaining_budget = max_uncompressed_bytes;
  let mut loaded: HashMap<&'static str, (String, Vec<u8>)> = HashMap::with_capacity(targets.len());
  for (base_name, entry_name) in targets {
    let bytes = read_bounded_entry(&mut archive, &entry_name, &mut remaining_budget, max_uncompressed_bytes)?;
    loaded.insert(base_name, (entry_name, bytes));
  }

  let replacements = rapid_rail_kl::normalize_entries(&loaded)?;
  if replacements.is_empty() {
    return Ok(false);
  }

  rewrite_zip_archive(&mut archive, writer, replacements)?;
  Ok(true)
}

#[cfg(test)]
#[path = "../../../test/unit/importer/normalize.rs"]
mod tests;
