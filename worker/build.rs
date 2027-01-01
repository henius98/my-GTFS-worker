use std::{env, error::Error, fs, path::PathBuf};

#[path = "../scripts/schema_parser.rs"]
mod schema_parser;
use schema_parser::parse_schema_file;

struct ProviderFlags {
  manual: Vec<String>,
  map_departure_times: Vec<String>,
}

fn parse_provider_flags(providers_toml: &str) -> Result<ProviderFlags, Box<dyn Error>> {
  let doc = providers_toml.parse::<toml_edit::DocumentMut>()?;
  let mut flags = ProviderFlags { manual: Vec::new(), map_departure_times: Vec::new() };
  for (section, is_manual) in [("providers", false), ("manual_providers", true)] {
    if let Some(entries) = doc.get(section).and_then(toml_edit::Item::as_array_of_tables) {
      for entry in entries {
        let is_active = entry.get("is_active").and_then(toml_edit::Item::as_bool).unwrap_or(true);
        if !is_active {
          continue;
        }
        let Some(name) = entry.get("name").and_then(toml_edit::Item::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
          continue;
        };
        let lowered = name.to_ascii_lowercase();
        if is_manual {
          flags.manual.push(lowered.clone());
        }
        if entry.get("map_departure_times").and_then(toml_edit::Item::as_bool).unwrap_or(false) {
          flags.map_departure_times.push(lowered);
        }
      }
    }
  }
  flags.manual.sort();
  flags.manual.dedup();
  flags.map_departure_times.sort();
  flags.map_departure_times.dedup();
  Ok(flags)
}

fn main() -> Result<(), Box<dyn Error>> {
  println!("cargo:rerun-if-changed=../migrations");
  println!("cargo:rerun-if-changed=../providers.toml");
  println!("cargo:rerun-if-changed=../scripts/schema_parser.rs");
  println!("cargo:rerun-if-changed=../scripts/sql_strings.rs");
  let out_dir = PathBuf::from(env::var("OUT_DIR")?);

  let migrations_dir = PathBuf::from("../migrations");
  let mut provider_dirs = if migrations_dir.exists() { fs::read_dir(&migrations_dir)?.map(|entry| entry.map(|entry| entry.path())).collect::<Result<Vec<_>, _>>()? } else { Vec::new() };
  provider_dirs.retain(|path| path.is_dir());
  provider_dirs.sort();

  let providers_toml_path = PathBuf::from("../providers.toml");
  let provider_flags =
    if providers_toml_path.exists() { parse_provider_flags(&fs::read_to_string(&providers_toml_path)?)? } else { ProviderFlags { manual: Vec::new(), map_departure_times: Vec::new() } };

  let mut code = String::from("type TableSchema = (&'static str, &'static [&'static str]);\ntype ProviderSchema = (&'static str, &'static [TableSchema]);\n\nconst SCHEMAS: &[ProviderSchema] = &[\n");
  for path in &provider_dirs {
    println!("cargo:rerun-if-changed={}", path.display());
    let Some(provider_name) = path.file_name().and_then(|name| name.to_str()) else {
      continue;
    };
    let schema_path = path.join("0_gtfs_schema.sql");
    if schema_path.exists() {
      println!("cargo:rerun-if-changed={}", schema_path.display());
      code.push_str(&format!("  (\"{}\", &[\n", provider_name.to_ascii_lowercase()));
      for (table, cols) in parse_schema_file(&schema_path) {
        code.push_str(&format!("    (\"{}\", &[", table.to_ascii_lowercase()));
        for col in &cols {
          code.push_str(&format!("\"{}\", ", col));
        }
        code.push_str("]),\n");
      }
      code.push_str("  ]),\n");
    }
  }
  code.push_str(
    "];\n\npub fn table_columns(provider: &str, table: &str) -> Option<&'static [&'static str]> {\n  SCHEMAS.iter().find(|(p, _)| p.eq_ignore_ascii_case(provider)).and_then(|(_, tables)| tables.iter().find(|(t, _)| t.eq_ignore_ascii_case(table))).map(|(_, cols)| *cols)\n}\n\nconst MANUAL_PROVIDERS: &[&str] = &[\n",
  );
  for provider in &provider_flags.manual {
    code.push_str(&format!("  \"{provider}\",\n"));
  }
  code.push_str(
    "];\n\npub fn is_manual_provider(provider: &str) -> bool {\n  MANUAL_PROVIDERS.iter().any(|p| p.eq_ignore_ascii_case(provider))\n}\n\nconst MAP_DEPARTURE_TIMES_PROVIDERS: &[&str] = &[\n",
  );
  for provider in &provider_flags.map_departure_times {
    code.push_str(&format!("  \"{provider}\",\n"));
  }
  code.push_str("];\n\npub fn has_map_departure_times(provider: &str) -> bool {\n  MAP_DEPARTURE_TIMES_PROVIDERS.iter().any(|p| p.eq_ignore_ascii_case(provider))\n}\n");

  fs::write(out_dir.join("schemas.rs"), code)?;
  Ok(())
}
