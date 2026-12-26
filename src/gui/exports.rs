//! File and disk export actions (SHV, SVG, sew-out sheets, DST/PES/JSON, 3D PNG, Designer 1 disks).

use super::{Designer1App, design_count};
use crate::disk::export_disk_from_designs;
use crate::formats::{
    EmbroideryFormat, dst::write_dst, json_export::write_inkstitch_json, pes::write_pes,
};
use crate::model::Design;
use crate::preview::{
    SvgPreviewOptions, render_design_svg, render_sew_out_sheet_svg_with_brand,
};
use std::fs;

impl Designer1App {

    pub(super) fn default_shv_export_filename(&self) -> String {
        let raw = if !self.name_override.trim().is_empty() {
            self.name_override.trim()
        } else if let Some(design) = &self.design
            && !design.name.trim().is_empty()
        {
            design.name.trim()
        } else {
            "DESIGN"
        };
        format!("{}.SHV", raw.to_ascii_uppercase())
    }

    pub(super) fn export_shv(&mut self) {
        self.rebuild_current();
        if self.shv_bytes.is_none() {
            return;
        }
        let default_name = self.default_shv_export_filename();
        if let Some(mut path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Husqvarna SHV", &["shv", "SHV"])
            .set_file_name(&default_name)
            .save_file()
        {
            if path.extension().is_none() {
                path.set_extension("SHV");
            }
            let bytes = self.shv_bytes.as_ref().unwrap();
            match std::fs::write(&path, bytes) {
                Ok(()) => {
                    if let Some(parent) = path.parent() {
                        self.remember_open_dir(parent);
                    }
                    self.status = format!("Exported {}", path.display());
                    self.error = None;
                }
                Err(err) => {
                    self.error = Some(format!("Failed to write {}: {err}", path.display()));
                }
            }
        }
    }

    pub(super) fn export_svg(&mut self) {
        let Some(design) = &self.design else {
            self.error = Some("Load a design before exporting SVG.".to_owned());
            return;
        };
        let base_name = self.effective_export_base_name(design);
        let default_name = format!("{base_name}.svg");
        if let Some(mut path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Scalable Vector Graphics", &["svg", "SVG"])
            .set_file_name(&default_name)
            .save_file()
        {
            if path.extension().is_none() {
                path.set_extension("svg");
            }
            let svg = render_design_svg(
                design,
                &SvgPreviewOptions {
                    width: 1000.0,
                    height: 1000.0,
                    show_jumps: self.path_view.show_jumps,
                    hoop_mm: self
                        .path_view
                        .hoop_preset
                        .dimensions_mm()
                        .map(|(w, h)| (w as f64, h as f64)),
                    guides: self
                        .svg_report
                        .as_ref()
                        .filter(|_| self.path_view.show_guides)
                        .map(|r| r.guides.clone())
                        .unwrap_or_default(),
                },
            );
            match fs::write(&path, svg) {
                Ok(()) => {
                    if let Some(parent) = path.parent() {
                        self.remember_open_dir(parent);
                    }
                    self.status = format!("Exported {}", path.display());
                    self.error = None;
                }
                Err(err) => {
                    self.error = Some(format!("Failed to write {}: {err}", path.display()));
                }
            }
        }
    }

    pub(super) fn export_sew_sheet(&mut self) {
        let Some(design) = &self.design else {
            self.error = Some("Load a design before exporting a sew-out sheet.".to_owned());
            return;
        };
        let base_name = self.effective_export_base_name(design);
        let default_name = format!("{base_name}-sew-sheet.svg");
        if let Some(mut path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("Scalable Vector Graphics", &["svg", "SVG"])
            .set_file_name(&default_name)
            .save_file()
        {
            if path.extension().is_none() {
                path.set_extension("svg");
            }
            let svg =
                render_sew_out_sheet_svg_with_brand(design, self.report.as_ref(), self.thread_brand);
            match fs::write(&path, svg) {
                Ok(()) => {
                    if let Some(parent) = path.parent() {
                        self.remember_open_dir(parent);
                    }
                    self.status = format!("Exported sew-out sheet {}", path.display());
                    self.error = None;
                }
                Err(err) => {
                    self.error = Some(format!("Failed to write {}: {err}", path.display()));
                }
            }
        }
    }

    pub(super) fn export_external_format(&mut self, format: EmbroideryFormat) {
        let Some(design) = self.design.clone() else {
            self.error = Some("Load a design before exporting.".to_owned());
            return;
        };
        let base_name = self.effective_export_base_name(&design);
        let ext = format.extension();
        let default_name = format!("{base_name}.{ext}");
        let filter_name = format.label();
        let upper_ext = ext.to_ascii_uppercase();
        if let Some(mut path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter(filter_name, &[ext, upper_ext.as_str()])
            .set_file_name(&default_name)
            .save_file()
        {
            if path.extension().is_none() {
                path.set_extension(ext);
            }
            let result = match format {
                EmbroideryFormat::Dst => write_dst(&design),
                EmbroideryFormat::Pes => write_pes(&design),
                EmbroideryFormat::Json => write_inkstitch_json(&design).map(String::into_bytes),
                _ => Err(anyhow::anyhow!("unsupported export format {}", format.label())),
            };
            match result.and_then(|bytes| fs::write(&path, bytes).map_err(anyhow::Error::from)) {
                Ok(()) => {
                    if let Some(parent) = path.parent() {
                        self.remember_open_dir(parent);
                    }
                    self.status = format!("Exported {}", path.display());
                    self.error = None;
                }
                Err(err) => {
                    self.error = Some(format!("Failed to export {}: {err:#}", path.display()));
                }
            }
        }
    }

    pub(super) fn export_3d_png(&mut self) {
        let Some(canvas) = &self.canvas else {
            self.error = Some("Load a design before exporting a 3D render.".to_owned());
            return;
        };
        let base_name = self.effective_export_base_name(&canvas.design);
        let default_name = format!("{base_name}-3d.png");
        let Some(mut path) = rfd::FileDialog::new()
            .set_directory(&self.last_open_dir)
            .add_filter("PNG Image", &["png", "PNG"])
            .set_file_name(&default_name)
            .save_file()
        else {
            return;
        };
        if path.extension().is_none() {
            path.set_extension("png");
        }
        let design = canvas.design.clone();
        let steps = self.stitch_steps.clone();
        let thread_indices = self.canvas_thread_indices.clone();
        let visible = self.visible_stitches;
        match self
            .embroidery
            .export_png(&design, &steps, &thread_indices, visible, 1600, 1200)
            .and_then(|bytes| fs::write(&path, bytes).map_err(anyhow::Error::from))
        {
            Ok(()) => {
                if let Some(parent) = path.parent() {
                    self.remember_open_dir(parent);
                }
                self.status = format!("Exported 3D studio render {}", path.display());
                self.error = None;
            }
            Err(err) => {
                self.error = Some(format!("3D PNG export failed: {err:#}"));
            }
        }
    }

    pub(super) fn effective_export_base_name(&self, design: &Design) -> String {
        if !self.name_override.trim().is_empty() {
            self.name_override.trim().to_owned()
        } else if !design.name.trim().is_empty() {
            design.name.trim().to_owned()
        } else {
            "design".to_owned()
        }
    }

    pub(super) fn export_disk(&mut self) {
        self.error = None;
        let Some(root) = self.disk_root.clone() else {
            self.error = Some("Open a disk root folder first.".to_owned());
            return;
        };
        match export_disk_from_designs(&root, &self.disk_designs, &self.disk_options()) {
            Ok(report) => {
                self.status = format!(
                    "Exported {} to {}",
                    design_count(report.designs.len()),
                    root.display()
                );
            }
            Err(err) => {
                self.error = Some(err.to_string());
                self.status = "Disk export failed.".to_owned();
            }
        }
    }
}
