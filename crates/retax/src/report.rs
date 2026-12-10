//! The JSON report that `retax inspect` writes.

use retax_pe::{ImportEntry, ImportLibrary, PeFile};
use serde::Serialize;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub files: Vec<FileReport>,
}

#[derive(Serialize)]
pub struct FileReport {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pe: Option<PeSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Serialize)]
pub struct PeSummary {
    pub machine: u16,
    pub entry_point_rva: u32,
    pub sections: Vec<SectionSummary>,
    pub imports: Vec<LibrarySummary>,
    pub delay_imports: Vec<LibrarySummary>,
    pub export_count: usize,
    pub tls_callback_count: usize,
    pub relocation_count: usize,
    pub exception_entry_count: usize,
}

#[derive(Serialize)]
pub struct SectionSummary {
    pub name: String,
    pub virtual_address: u32,
    pub virtual_size: u32,
    pub raw_size: u32,
    pub characteristics: u32,
}

#[derive(Serialize)]
pub struct LibrarySummary {
    pub library: String,
    pub entries: Vec<EntrySummary>,
}

#[derive(Serialize)]
#[serde(untagged)]
pub enum EntrySummary {
    Name { name: String, hint: u16 },
    Ordinal { ordinal: u16 },
}

pub fn summarize(pe: &PeFile) -> PeSummary {
    PeSummary {
        machine: pe.machine,
        entry_point_rva: pe.entry_point_rva,
        sections: pe
            .sections
            .iter()
            .map(|section| SectionSummary {
                name: section.name.clone(),
                virtual_address: section.virtual_address,
                virtual_size: section.virtual_size,
                raw_size: section.raw_size,
                characteristics: section.characteristics,
            })
            .collect(),
        imports: pe.imports.iter().map(summarize_library).collect(),
        delay_imports: pe.delay_imports.iter().map(summarize_library).collect(),
        export_count: pe
            .exports
            .as_ref()
            .map_or(0, |exports| exports.functions.len()),
        tls_callback_count: pe.tls.as_ref().map_or(0, |tls| tls.callbacks.len()),
        relocation_count: pe.relocations.iter().map(|block| block.entries.len()).sum(),
        exception_entry_count: pe.exceptions.len(),
    }
}

fn summarize_library(library: &ImportLibrary) -> LibrarySummary {
    LibrarySummary {
        library: library.name.clone(),
        entries: library
            .entries
            .iter()
            .map(|entry| match entry {
                ImportEntry::Name { hint, name } => EntrySummary::Name {
                    name: name.clone(),
                    hint: *hint,
                },
                ImportEntry::Ordinal(ordinal) => EntrySummary::Ordinal { ordinal: *ordinal },
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use retax_pe::{
        Export, Exports, ImportEntry, ImportLibrary, Relocation, RelocationBlock, RuntimeFunction,
        Section, Tls,
    };

    fn pe() -> PeFile {
        PeFile {
            machine: 0x8664,
            characteristics: 0,
            image_base: 0x1_4000_0000,
            entry_point_rva: 0x1000,
            section_alignment: 0x1000,
            file_alignment: 0x200,
            size_of_image: 0x4000,
            size_of_headers: 0x200,
            subsystem: 3,
            dll_characteristics: 0,
            data_directories: Vec::new(),
            sections: vec![Section {
                name: ".text".into(),
                virtual_address: 0x1000,
                virtual_size: 0x100,
                raw_offset: 0x400,
                raw_size: 0x200,
                characteristics: 0x6000_0020,
            }],
            imports: vec![ImportLibrary {
                name: "a.dll".into(),
                address_table_rva: 0x1120,
                entries: vec![
                    ImportEntry::Name {
                        hint: 3,
                        name: "Foo".into(),
                    },
                    ImportEntry::Ordinal(7),
                ],
            }],
            delay_imports: Vec::new(),
            exports: Some(Exports {
                name: "x.dll".into(),
                ordinal_base: 1,
                functions: vec![
                    Export {
                        ordinal: 1,
                        rva: 0x1000,
                        names: Vec::new(),
                    },
                    Export {
                        ordinal: 2,
                        rva: 0x1010,
                        names: vec!["Named".into()],
                    },
                ],
                empty_names: Vec::new(),
            }),
            tls: Some(Tls {
                raw_data_start_va: 0,
                raw_data_end_va: 0,
                address_of_index_va: 0,
                callbacks_va: 0,
                size_of_zero_fill: 0,
                characteristics: 0,
                callbacks: vec![0x1_4000_1000, 0x1_4000_1010],
            }),
            relocations: vec![
                RelocationBlock {
                    page_rva: 0x1000,
                    entries: vec![
                        Relocation {
                            kind: 10,
                            offset: 0,
                        },
                        Relocation {
                            kind: 10,
                            offset: 8,
                        },
                    ],
                },
                RelocationBlock {
                    page_rva: 0x2000,
                    entries: vec![Relocation {
                        kind: 10,
                        offset: 0,
                    }],
                },
            ],
            exceptions: vec![RuntimeFunction {
                begin_rva: 0x1000,
                end_rva: 0x1100,
                unwind_info_rva: 0x3000,
            }],
        }
    }

    #[test]
    fn summarize_counts_each_structure() {
        let summary = summarize(&pe());
        assert_eq!(summary.machine, 0x8664);
        assert_eq!(summary.entry_point_rva, 0x1000);
        assert_eq!(summary.sections.len(), 1);
        assert_eq!(summary.sections[0].name, ".text");
        assert!(summary.delay_imports.is_empty());
        assert_eq!(summary.export_count, 2);
        assert_eq!(summary.tls_callback_count, 2);
        assert_eq!(summary.relocation_count, 3);
        assert_eq!(summary.exception_entry_count, 1);
    }

    #[test]
    fn entries_serialize_without_a_tag() {
        let value = serde_json::to_value(summarize(&pe())).unwrap();
        assert_eq!(value["imports"][0]["library"], "a.dll");
        assert_eq!(
            value["imports"][0]["entries"][0],
            serde_json::json!({"name": "Foo", "hint": 3})
        );
        assert_eq!(
            value["imports"][0]["entries"][1],
            serde_json::json!({"ordinal": 7})
        );
    }
}
