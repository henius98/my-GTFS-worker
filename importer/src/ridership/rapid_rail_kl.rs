/// Nominal passenger capacity per train/bus for `rapid-rail-kl` lines.
pub(crate) const DEFAULT_VEHICLE_CAPACITY: f64 = 600.0;

/// Verified RapidKL paid-area interchange links between GTFS `stops.stop_id` values
/// with estimated platform-to-platform walk time in seconds.
///
/// Out-of-station tap-out transfers (KL Sentral KJ15/MR1, Bukit Bintang KG18A/MR6,
/// Ampang Park KJ9/PY20, Muzium Negara KG15/KJ15) are excluded so single
/// tap-in/tap-out OD records follow real faregate connectivity.
pub(crate) const PAID_INTERCHANGE_PAIRS: &[(&str, &str, u32)] = &[
  // Chan Sow Lin (Ampang / Sri Petaling / Putrajaya)
  ("AG11", "SP11", 45),
  ("AG11", "PY24", 240),
  ("SP11", "PY24", 240),
  // Maluri (Ampang / Kajang)
  ("AG13", "KG22", 240),
  // Titiwangsa (Sri Petaling / Monorail / Putrajaya)
  ("SP3", "MR11", 210),
  ("SP3", "PY17", 270),
  ("MR11", "PY17", 270),
  // Masjid Jamek (Sri Petaling / Kelana Jaya)
  ("SP7", "KJ13", 150),
  // Plaza Rakyat <-> Merdeka (Sri Petaling / Kajang paid underground walkway)
  ("SP8", "KG17", 330),
  // Hang Tuah (Sri Petaling / Monorail)
  ("SP9", "MR4", 150),
  // Sungai Besi (Sri Petaling / Putrajaya)
  ("SP16", "PY29", 150),
  // Putra Heights (Sri Petaling / Kelana Jaya)
  ("SP31", "KJ37", 45),
  // USJ 7 (Kelana Jaya / BRT Sunway Line integrated paid concourse)
  ("KJ31", "BRT7", 150),
  // Pasar Seni (Kelana Jaya / Kajang)
  ("KJ14", "KG16", 240),
  // Kwasa Damansara (Kajang / Putrajaya)
  ("KG04", "PY01", 45),
  // Tun Razak Exchange (Kajang / Putrajaya)
  ("KG20", "PY23", 45),
  // Bandar Utama (Kajang / Shah Alam)
  ("KG09", "SA1", 240),
  // Glenmarie (Kelana Jaya / Shah Alam)
  ("KJ27", "SA7", 240),
];

pub(crate) fn route_vehicle_capacity(route_id: &str) -> Option<f64> {
  match route_id.trim() {
    "BRT" => Some(67.0),
    "MR" => Some(320.0),
    "SA" => Some(450.0),
    "KJ" => Some(580.0),
    "AG" | "PH" => Some(1128.0),
    "KGL" | "PYL" => Some(1200.0),
    _ => None,
  }
}

/// Maps a Rapid Explorer station code (e.g. `AG01`, `KG18`, `PYL24`, `KG20`) to
/// one or more normalized `rapid-rail-kl` GTFS `stops.stop_id` values.
///
/// Shared-faregate interchanges return both the primary stop and its integrated
/// alias so every active GTFS `stop_id` resolves directly.
pub(crate) fn map_rapid_rail_stop_ids(source_code: &str) -> Vec<String> {
  let code = source_code.trim();
  if code.is_empty() || code == "A0" {
    return Vec::new();
  }

  // Shared Ampang / Sri Petaling trunk (AG1..AG10 are removed by rapid_rail_kl.rs; SP1..SP10 remain).
  if let Some(num_str) = code.strip_prefix("AG")
    && let Ok(num) = num_str.parse::<u32>()
    && (1..=10).contains(&num)
  {
    return vec![format!("SP{num}")];
  }

  // Putrajaya Line: PYLnn -> PYnn (retains zero-padding to match GTFS PY03..PY41).
  if let Some(rest) = code.strip_prefix("PYL")
    && !rest.is_empty()
  {
    return vec![format!("PY{rest}")];
  }

  // Bukit Bintang MRT stop ID in GTFS is KG18A.
  if code == "KG18" {
    return vec!["KG18A".to_owned()];
  }

  // Integrated single-faregate interchanges sharing one Explorer station code.
  match code {
    "AG11" => return vec!["AG11".to_owned(), "SP11".to_owned()],
    "SP31" => return vec!["SP31".to_owned(), "KJ37".to_owned()],
    "KG04" => return vec!["KG04".to_owned(), "PY01".to_owned()],
    "KG20" => return vec!["KG20".to_owned(), "PY23".to_owned()],
    _ => {}
  }

  // GTFS omits leading zeros for AG, BRT, KJ, MR, SA, SP (while keeping KG04..KG09 & PY03..PY09 padded).
  for prefix in ["BRT", "AG", "KJ", "MR", "SA", "SP"] {
    if let Some(rest) = code.strip_prefix(prefix)
      && rest.starts_with('0')
      && let Ok(num) = rest.parse::<u32>()
    {
      return vec![format!("{prefix}{num}")];
    }
  }

  vec![code.to_owned()]
}
