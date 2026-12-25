//! Ink/Stitch JSON exporter so any loaded design (SHV, PES, DST, VP3, JEF, EXP, SVG)
//! can be exported back into Ink/Stitch's JSON interchange format.

use crate::model::Design;
use anyhow::Result;
use serde::Serialize;

#[derive(Serialize)]
struct ExportInkStitchFile<'a> {
    extras: ExportExtras<'a>,
    threadlist: Vec<ExportThread>,
    stitches: Vec<(f64, f64, String)>,
}

#[derive(Serialize)]
struct ExportExtras<'a> {
    name: &'a str,
}

#[derive(Serialize)]
struct ExportThread {
    color: String,
    description: Option<String>,
    catalog_number: Option<String>,
    brand: Option<String>,
}

/// Serialize a [`Design`] as Ink/Stitch-compatible JSON (using `+Y` down screen coordinates).
pub fn write_inkstitch_json(design: &Design) -> Result<String> {
    let threadlist = design
        .threads
        .iter()
        .map(|t| ExportThread {
            color: t.effective_rgb().to_hex(),
            description: Some(t.display_name().to_owned()),
            catalog_number: t.catalog_number.clone(),
            brand: t.brand.clone(),
        })
        .collect();

    let stitches = design
        .points
        .iter()
        .map(|p| (p.x as f64, (-p.y) as f64, p.command.to_string()))
        .collect();

    let payload = ExportInkStitchFile {
        extras: ExportExtras { name: &design.name },
        threadlist,
        stitches,
    };
    Ok(serde_json::to_string_pretty(&payload)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inkstitch::{LoadOptions, load_inkstitch_json_file};
    use crate::model::{StitchCommand, StitchPoint, Thread};

    #[test]
    fn inkstitch_json_export_round_trips_through_loader() {
        let design = Design {
            name: "RoundTrip".to_owned(),
            threads: vec![Thread::from_parts(
                Some("#0e5fbb".to_owned()),
                Some("Cobalt".to_owned()),
                Some("3622".to_owned()),
                Some("Isacord".to_owned()),
            )],
            points: vec![
                StitchPoint { x: -20, y: 10, command: StitchCommand::Jump },
                StitchPoint { x: -20, y: 10, command: StitchCommand::Stitch },
                StitchPoint { x: 20, y: -10, command: StitchCommand::Stitch },
                StitchPoint { x: 20, y: -10, command: StitchCommand::End },
            ],
        };
        let json = write_inkstitch_json(&design).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("RoundTrip.json");
        std::fs::write(&path, json).unwrap();
        let reloaded = load_inkstitch_json_file(&path, &LoadOptions::default()).unwrap();
        assert_eq!(reloaded.name, "RoundTrip");
        assert_eq!(reloaded.threads[0].brand.as_deref(), Some("Isacord"));
        assert_eq!(reloaded.stats().stitches, 2);
        assert_eq!(reloaded.points[1].y, 10);
        assert_eq!(reloaded.points[2].y, -10);
    }
}
