use super::canvas_2d::*;
use super::gotek_ops::*;
use super::lcd::*;
use super::settings::*;
use super::workspace::*;
use super::*;
use crate::color::Rgb;
use crate::disk::export_disk_from_designs;
use crate::formats::pes::write_pes;
use crate::gotek::{create_designer_disk_image, inspect_slot, write_slot};
use crate::model::{StitchCommand, StitchPoint, Thread};
use crate::shv::validate_generated_shv;
use crate::svg::{StitchKindChoice, compile_svg_file, sidecar_recipe_path};
use egui::{Key, Pos2, Rect};
use egui_phosphor::regular as icons;
use embroidery::{FabricMaterial, ThreadFinish};
use std::fs;

#[test]
fn toml_path_string_round_trips_quotes_and_backslashes() {
    let path = r#"/tmp/designer "one"\folder"#;
    let encoded = format!("\"{}\"", escape_toml_string(path));
    assert_eq!(parse_toml_string(&encoded).as_deref(), Some(path));
}

#[cfg(target_os = "windows")]
#[test]
fn windows_settings_use_local_app_data() {
    let path = windows_settings_path(Some(r"C:\Users\Test User\AppData\Local".into())).unwrap();
    assert_eq!(
        path,
        PathBuf::from(r"C:\Users\Test User\AppData\Local\designer1-rs\gui.toml")
    );
    assert_eq!(windows_settings_path(None), None);
    assert_eq!(windows_settings_path(Some("".into())), None);
}

#[test]
fn persisted_directory_round_trips_windows_paths() {
    let dir = std::env::temp_dir().join(format!(
        "designer1-settings-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let settings = dir.join("nested/gui.toml");
    let path = PathBuf::from(r#"D:\刺繍 designs\folder "one""#);
    assert_eq!(load_last_open_dir_from(&settings), None);
    save_last_open_dir_to(&settings, &path).unwrap();
    assert_eq!(load_last_open_dir_from(&settings), Some(path));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn design_comparison_classifies_replacements_additions_and_removals() {
    let existing = vec![
        "Flowers".to_owned(),
        "Bird".to_owned(),
        "Bird".to_owned(),
        "Old Design".to_owned(),
    ];
    let expected = vec![
        "flowers".to_owned(),
        "Bird".to_owned(),
        "New Design".to_owned(),
    ];

    let comparison = compare_design_names(&existing, &expected);
    assert_eq!(
        comparison.replaced,
        vec!["Bird".to_owned(), "flowers".to_owned()]
    );
    assert_eq!(comparison.added, vec!["New Design".to_owned()]);
    assert_eq!(
        comparison.removed,
        vec!["Bird".to_owned(), "Old Design".to_owned()]
    );
}

#[test]
fn slot_navigation_wraps_for_scans() {
    assert_eq!(advance_slot_number(0, 3), 1);
    assert_eq!(advance_slot_number(2, 3), 0);
}

#[test]
fn availability_includes_unformatted_non_designer_and_design_free_slots() {
    let inspection =
        |valid_fat12_1440, designer1_disk, design_names: Vec<&str>| SlotInspection {
            device: PathBuf::from("bank.img"),
            slot: 1,
            valid_fat12_1440,
            designer1_disk,
            label: None,
            disk_title: None,
            files: Vec::new(),
            design_names: design_names.into_iter().map(str::to_owned).collect(),
            menus: Vec::new(),
        };

    assert!(slot_is_available(&inspection(false, false, vec![])));
    assert!(slot_is_available(&inspection(true, false, vec![])));
    assert!(slot_is_available(&inspection(true, true, vec![])));
    assert!(!slot_is_available(&inspection(true, true, vec!["Flowers"])));
}

#[test]
fn cached_slot_is_reused_until_forced_refresh() {
    let mut app = Designer1App {
        gotek_device_path: "bank.img".to_owned(),
        gotek_slot: 7,
        ..Default::default()
    };
    let cached = SlotInspection {
        device: PathBuf::from("bank.img"),
        slot: 7,
        valid_fat12_1440: true,
        designer1_disk: true,
        label: Some("DESIGNER1".to_owned()),
        disk_title: None,
        files: Vec::new(),
        design_names: vec!["Flowers".to_owned()],
        menus: Vec::new(),
    };
    app.gotek_slot_cache
        .insert((cached.device.clone(), cached.slot), cached.clone());

    app.schedule_gotek_slot_inspection(GOTEK_INSPECTION_DEBOUNCE);
    assert_eq!(
        app.gotek_slot_inspection
            .as_ref()
            .map(|inspection| &inspection.design_names),
        Some(&cached.design_names)
    );
    assert!(app.gotek_inspection_due.is_none());

    app.force_gotek_slot_inspection();
    assert!(app.gotek_slot_inspection.is_none());
    assert!(app.gotek_inspection_due.is_some());
    assert!(
        !app.gotek_slot_cache
            .contains_key(&(PathBuf::from("bank.img"), 7))
    );
}

#[test]
fn canvas_resize_waits_for_the_last_size_change() {
    let ctx = egui::Context::default();
    let mut resize = CanvasResize::default();
    let mut active = |width, time| {
        let mut active = false;
        let _ = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 480.0))),
                time: Some(time),
                ..Default::default()
            },
            |ui| active = resize.active(ui),
        );
        active
    };
    assert!(!active(640.0, 0.0));
    assert!(active(650.0, 0.01));
    assert!(active(660.0, 0.08));
    assert!(active(660.0, 0.12));
    assert!(!active(660.0, 0.20));
}

pub(super) fn sample_design(name: &str, max_abs_coord: i32) -> Design {
    Design {
        name: name.to_owned(),
        threads: vec![Thread::from_parts(
            Some("#df5bd7".to_owned()),
            None,
            None,
            None,
        )],
        points: vec![
            StitchPoint {
                x: -max_abs_coord,
                y: -max_abs_coord,
                command: StitchCommand::Jump,
            },
            StitchPoint {
                x: max_abs_coord,
                y: max_abs_coord,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: 0,
                y: 0,
                command: StitchCommand::End,
            },
        ],
    }
}

#[test]
fn only_convex_guides_are_filled() {
    let ring = |step: f32, n: usize| -> Vec<[f32; 2]> {
        (0..n).map(|i| Vec2::angled(i as f32 * step).into()).collect()
    };
    let tau = std::f32::consts::TAU;
    let mut circle = ring(tau / 40.0, 40);
    circle.push(circle[0]);
    assert!(is_convex(&circle));
    // Straight sides with an extra point, in the opposite direction.
    assert!(is_convex(&[[0., 0.], [0., 5.], [0., 9.], [4., 9.], [4., 0.]]));
    assert!(!is_convex(&[[0., 0.], [4., 0.], [1., 1.], [0., 4.]]));
    // A pentagram always turns the same way but overlaps itself.
    assert!(!is_convex(&ring(tau * 0.4, 5)));
}

#[test]
fn preview_shortcuts_preserve_path_view_and_playback() {
    let mut app = Designer1App::default();
    app.rebuild_from_design(sample_design("Preview", 50))
        .unwrap();
    app.path_view.zoom = 2.0;
    let ctx = egui::Context::default();
    let key = |app: &mut Designer1App, key| {
        let events = [true, false].map(|pressed| egui::Event::Key {
            key,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = ctx.run_ui(
            egui::RawInput {
                events: events.into(),
                ..Default::default()
            },
            |_| app.handle_keyboard_shortcuts(&ctx),
        );
    };
    key(&mut app, Key::V);
    assert!(app.embroidery.enabled);
    key(&mut app, Key::F);
    assert_eq!(app.path_view.zoom, 2.0);
    key(&mut app, Key::ArrowLeft);
    key(&mut app, Key::V);
    assert!(!app.embroidery.enabled);
    assert_eq!(app.visible_stitches, app.stitch_steps.len() - 1);
    key(&mut app, Key::V);
    let path_jumps = app.path_view.show_jumps;
    key(&mut app, Key::J);
    assert!(app.embroidery.enabled);
    assert_eq!(app.path_view.show_jumps, path_jumps);
    key(&mut app, Key::U);
    assert!(app.embroidery.enabled);
    assert!(!app.path_view.show_guides);
    key(&mut app, Key::H);
    assert!(!app.embroidery.enabled);
    assert_eq!(app.path_view.color_mode, CanvasColorMode::Machine4Bpp);
}

pub(super) fn preview_gpu() -> Option<eframe::egui_wgpu::RenderState> {
    use eframe::{egui_wgpu, wgpu};
    let gpu = match pollster::block_on(egui_wgpu::RenderState::create(
        &Default::default(),
        &wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env()),
        None,
        Default::default(),
    )) {
        Ok(gpu) => gpu,
        Err(egui_wgpu::WgpuError::RequestAdapterError(err)) => {
            eprintln!("Skipping GPU preview test because no adapter is available ({err})");
            return None;
        }
        Err(err) => panic!("{err}"),
    };
    let adapter = gpu.adapter.get_info();
    eprintln!("Testing {} on {:?}", adapter.name, adapter.backend);
    Some(gpu)
}

#[test]
fn preview_renders_and_releases_resized_textures_when_wgpu_is_available() {
    use eframe::wgpu;
    let Some(gpu) = preview_gpu() else { return };
    let ctx = egui::Context::default();
    let mut app = Designer1App::default();
    app.embroidery.gpu = Some(gpu.clone());
    app.embroidery.enabled = true;
    let theme = StudioTheme::for_mode(app.dark_mode);
    let paint = |app: &mut Designer1App, width, time| {
        let input = egui::RawInput {
            time: Some(time),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 480.0))),
            ..Default::default()
        };
        let frame = ctx.run_ui(input, |ui| app.show_central_canvas(ui, &theme));
        let meshes = ctx.tessellate(frame.shapes, frame.pixels_per_point);
        meshes
            .iter()
            .find_map(|job| match &job.primitive {
                egui::epaint::Primitive::Mesh(mesh)
                    if matches!(mesh.texture_id, egui::TextureId::User(_)) =>
                {
                    Some(mesh.texture_id)
                }
                _ => None,
            })
            .expect("a native embroidery texture")
    };
    app.rebuild_from_design(sample_design("Small", 50)).unwrap();
    let original = paint(&mut app, 640.0, 0.0);
    assert_eq!(paint(&mut app, 680.0, 0.02), original);
    assert_eq!(paint(&mut app, 720.0, 0.04), original);
    let settled = paint(&mut app, 720.0, 0.20);
    assert_ne!(settled, original);
    assert!(gpu.renderer.read().texture(&original).is_none());
    app.set_visible_stitches_manual(0);
    assert_eq!(paint(&mut app, 720.0, 0.21), settled);
    app.rebuild_from_design(sample_design("Large", 750))
        .unwrap();
    let resized = paint(&mut app, 760.0, 0.22);
    assert_ne!(settled, resized);
    assert!(gpu.renderer.read().texture(&settled).is_none());
    assert!(gpu.renderer.read().texture(&resized).is_some());
    drop(app);
    assert!(gpu.renderer.read().texture(&resized).is_none());
    gpu.device
        .poll(wgpu::PollType::wait_indefinitely())
        .unwrap();
}

#[test]
fn reordering_disk_designs_updates_slots_and_selection() {
    let mut app = Designer1App {
        disk_root: Some(PathBuf::from("disk")),
        disk_designs: vec![
            DiskDesignInput {
                slot: 1,
                source: PathBuf::from("a.json"),
                label: "Alpha".to_owned(),
                design: sample_design("Alpha", 100),
            },
            DiskDesignInput {
                slot: 2,
                source: PathBuf::from("b.json"),
                label: "Beta".to_owned(),
                design: sample_design("Beta", 100),
            },
        ],
        selected_disk_index: Some(1),
        ..Default::default()
    };

    app.move_selected_disk_design(-1);
    assert_eq!(app.selected_disk_index, Some(0));
    assert_eq!(app.disk_designs[0].label, "Beta");
    assert_eq!(app.disk_designs[0].slot, 1);
    assert_eq!(app.disk_designs[1].label, "Alpha");
    assert_eq!(app.disk_designs[1].slot, 2);
}

#[test]
fn folders_past_six_designs_page_through_menus() {
    let mut app = Designer1App {
        disk_root: Some(PathBuf::from("disk")),
        disk_designs: (1..=8)
            .map(|slot| DiskDesignInput {
                slot,
                source: PathBuf::from(format!("{slot}.json")),
                label: format!("D{slot}"),
                design: sample_design("D", 100),
            })
            .collect(),
        ..Default::default()
    };
    app.select_disk_design(5);
    app.mhv_texture_dirty = false;
    assert_eq!(app.viewed_menu_range(), 0..6);
    assert_eq!(app.active_slot_badge(), "DES01_06");

    app.move_selected_disk_design(1);
    assert_eq!(app.viewed_menu(), 2);
    assert_eq!(app.viewed_menu_range(), 6..8);
    assert_eq!(app.active_slot_badge(), "DES02_01");
    assert!(app.mhv_texture_dirty);

    app.mhv_texture_dirty = false;
    app.select_disk_design(0);
    assert!(app.mhv_texture_dirty);

    // Each targeted menu receives its own share of a spilled folder.
    app.gotek_export_mode = GotekExportMode::Menu2;
    assert_eq!(app.gotek_scope_designs().len(), 2);
    app.gotek_export_mode = GotekExportMode::Menu3;
    assert!(app.gotek_scope_designs().is_empty());
    app.gotek_export_mode = GotekExportMode::SingleMenu;
    assert_eq!(app.gotek_scope_designs().len(), 8);

    // Six or fewer can still be sent to any menu.
    app.disk_designs.truncate(6);
    app.gotek_export_mode = GotekExportMode::Menu3;
    assert_eq!(app.gotek_scope_designs().len(), 6);

    let ctx = egui::Context::default();
    ctx.set_fonts(build_font_definitions());
    app.apply_visuals(&ctx);
    for view in [LcdView::MhvGrid, LcdView::PhvRoot] {
        app.lcd_view = view;
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| app.show_app_ui(ui));
        check_narrow_layout(&mut app);
    }
}

#[test]
fn renaming_disk_design_updates_slot_label_and_export_default() {
    let mut app = Designer1App {
        disk_root: Some(PathBuf::from("disk")),
        disk_designs: vec![DiskDesignInput {
            slot: 1,
            source: PathBuf::from("a.json"),
            label: "Alpha".to_owned(),
            design: sample_design("Alpha", 100),
        }],
        ..Default::default()
    };
    app.select_disk_design(0);
    assert_eq!(app.default_shv_export_filename(), "ALPHA.SHV");

    app.name_override = "CustomOne".to_owned();
    app.apply_name_override_change();
    assert_eq!(app.disk_designs[0].label, "CustomOne");
    assert_eq!(app.design.as_ref().unwrap().name, "CustomOne");
    assert_eq!(app.default_shv_export_filename(), "CUSTOMONE.SHV");
}

#[test]
fn hoop_fit_check_detects_in_and_out_of_bounds() {
    let inside = sample_design("inside", 450).stats();
    let outside = sample_design("outside", 550).stats();

    assert!(HoopPreset::Standard100.fits_design(&inside));
    assert!(!HoopPreset::Standard100.fits_design(&outside));
    assert!(HoopPreset::Large150x240.fits_design(&outside));
    assert!(HoopPreset::Off.fits_design(&outside));
}

#[test]
fn destructive_gotek_write_requires_confirmation() {
    use crate::gotek::SlotMenuInspection;

    let mut app = Designer1App {
        disk_root: Some(PathBuf::from("disk")),
        disk_designs: vec![DiskDesignInput {
            slot: 1,
            source: PathBuf::from("a.json"),
            label: "Alpha".to_owned(),
            design: sample_design("Alpha", 100),
        }],
        gotek_device_path: "bank.img".to_owned(),
        gotek_slot: 1,
        gotek_export_mode: GotekExportMode::SingleMenu,
        gotek_slot_inspection: Some(SlotInspection {
            device: PathBuf::from("bank.img"),
            slot: 1,
            valid_fat12_1440: true,
            designer1_disk: true,
            label: Some("DESIGNER1".to_owned()),
            disk_title: None,
            files: Vec::new(),
            design_names: vec!["Alpha".to_owned(), "ExtraMenuDesign".to_owned()],
            menus: vec![
                SlotMenuInspection {
                    index: 1,
                    label: Some("Menu 1".to_owned()),
                    files: Vec::new(),
                    design_names: vec!["Alpha".to_owned()],
                    designs: Vec::new(),
                },
                SlotMenuInspection {
                    index: 2,
                    label: Some("Menu 2".to_owned()),
                    files: Vec::new(),
                    design_names: vec!["ExtraMenuDesign".to_owned()],
                    designs: Vec::new(),
                },
            ],
        }),
        ..Default::default()
    };

    assert!(app.gotek_write_warning().is_some());
    app.request_gotek_write();
    assert!(app.gotek_pending_confirm.is_some());
    assert!(app.gotek_write_job.is_none());

    // Switching to targeted Menu 1 mode preserves Menu 2 and matches Menu 1 cleanly.
    app.gotek_pending_confirm = None;
    app.gotek_export_mode = GotekExportMode::Menu1;
    assert!(app.gotek_write_warning().is_none());
}

#[test]
fn phosphor_fonts_registered_for_proportional_and_monospace() {
    let fonts = build_font_definitions();
    assert!(fonts.font_data.contains_key("phosphor"));
    assert!(fonts.font_data["phosphor"].tweak.scale > 1.0);
    assert!(
        fonts.families[&egui::FontFamily::Proportional]
            .iter()
            .any(|name| name == "phosphor")
    );
    assert!(
        fonts.families[&egui::FontFamily::Monospace]
            .iter()
            .any(|name| name == "phosphor")
    );
}

#[test]
fn smallest_fitting_hoop_picks_smallest_preset_and_caps_at_mega() {
    let fits_standard = sample_design("small", 450).stats();
    let fits_large = sample_design("large", 700).stats();
    let fits_mega_y_only = Design {
        name: "tall".to_owned(),
        threads: vec![Thread::from_parts(
            Some("#df5bd7".to_owned()),
            None,
            None,
            None,
        )],
        points: vec![
            StitchPoint {
                x: -600,
                y: -1500,
                command: StitchCommand::Jump,
            },
            StitchPoint {
                x: 600,
                y: 1500,
                command: StitchCommand::Stitch,
            },
            StitchPoint {
                x: 0,
                y: 0,
                command: StitchCommand::End,
            },
        ],
    }
    .stats();
    let oversized = sample_design("oversized", 900).stats();

    assert_eq!(
        HoopPreset::smallest_fitting(&fits_standard),
        HoopPreset::Standard100
    );
    assert_eq!(
        HoopPreset::smallest_fitting(&fits_large),
        HoopPreset::Large150x240
    );
    assert_eq!(
        HoopPreset::smallest_fitting(&fits_mega_y_only),
        HoopPreset::Mega150x360
    );
    let fallback = HoopPreset::smallest_fitting(&oversized);
    assert_eq!(fallback, HoopPreset::Mega150x360);
    assert!(!fallback.fits_design(&oversized));
}

#[test]
fn selecting_disk_design_auto_selects_smallest_fitting_hoop() {
    let mut app = Designer1App {
        disk_root: Some(PathBuf::from("disk")),
        disk_designs: vec![
            DiskDesignInput {
                slot: 1,
                source: PathBuf::from("small.json"),
                label: "Small".to_owned(),
                design: sample_design("Small", 450),
            },
            DiskDesignInput {
                slot: 2,
                source: PathBuf::from("large.json"),
                label: "Large".to_owned(),
                design: sample_design("Large", 700),
            },
        ],
        ..Default::default()
    };

    app.select_disk_design(0);
    assert_eq!(app.path_view.hoop_preset, HoopPreset::Standard100);

    app.select_disk_design(1);
    assert_eq!(app.path_view.hoop_preset, HoopPreset::Large150x240);

    // Re-selecting the same design (e.g. during rebuild) preserves manual hoop overrides.
    app.path_view.hoop_preset = HoopPreset::Mega150x360;
    app.select_disk_design(1);
    assert_eq!(app.path_view.hoop_preset, HoopPreset::Mega150x360);

    // Explicitly turning the hoop overlay off stays off when switching designs.
    app.path_view.hoop_preset = HoopPreset::Off;
    app.select_disk_design(0);
    assert_eq!(app.path_view.hoop_preset, HoopPreset::Off);
}

#[test]
fn pixel_perfect_lcd_size_produces_exact_integer_physical_pixels() {
    for ppp in [1.0_f32, 1.25, 1.5, 2.0] {
        let (size, scale) = pixel_perfect_lcd_size(238.0, 244.0, 320.0, None, ppp, 1.0);
        assert_eq!(scale, scale.round());
        assert!(scale >= 1.0);
        let phys_w = size.x * ppp;
        let phys_h = size.y * ppp;
        assert!((phys_w - 238.0 * scale).abs() < 1e-4);
        assert!((phys_h - 244.0 * scale).abs() < 1e-4);
    }
    assert_eq!(format_duration(0.4), "0s");
    assert_eq!(format_duration(45.0), "45s");
    assert_eq!(format_duration(680.0), "11m 20s");
    assert_eq!(format_duration(3900.0), "1h 05m");
}

#[test]
fn gui_settings_round_trips_all_preferences_and_recents() {
    let dir = tempfile::tempdir().unwrap();
    let settings_path = dir.path().join("designer1-rs/gui.toml");
    let settings = GuiSettings {
        last_open_dir: Some(PathBuf::from(r#"/tmp/embroidery "one""#)),
        density: Density::Compact,
        dark_mode: false,
        canvas_backdrop: CanvasBackdrop::DarkSlate,
        cloth_color: Rgb::new(32, 58, 96),
        fabric_material: FabricMaterial::Denim,
        thread_finish: ThreadFinish::Metallic,
        thread_brand: ThreadBrand::Isacord,
        auto_reload_folder: true,
        live_watch: false,
        playback_speed: PlaybackSpeed::Fast4x,
        pause_on_stop: true,
        recent_paths: vec![
            PathBuf::from(r#"/tmp/folder "two""#),
            PathBuf::from("/tmp/design.shv"),
        ],
    };
    settings.save_to(&settings_path).unwrap();
    let reloaded = GuiSettings::load_from(&settings_path);
    assert_eq!(reloaded, settings);
}

#[test]
fn gui_settings_falls_back_to_legacy_density_file_and_preserves_keys_on_dir_save() {
    let dir = tempfile::tempdir().unwrap();
    let settings_path = dir.path().join("gui.toml");
    fs::write(settings_path.with_file_name("density"), "Spacious\n").unwrap();

    let from_legacy = GuiSettings::load_from(&settings_path);
    assert_eq!(from_legacy.density, Density::Spacious);

    let full = GuiSettings {
        last_open_dir: Some(PathBuf::from("/tmp/old")),
        density: Density::Compact,
        dark_mode: false,
        canvas_backdrop: CanvasBackdrop::MachineAmber,
        cloth_color: Rgb::new(182, 6, 93),
        fabric_material: FabricMaterial::Terry,
        thread_finish: ThreadFinish::Cotton,
        thread_brand: ThreadBrand::MadeiraRayon,
        auto_reload_folder: true,
        live_watch: false,
        playback_speed: PlaybackSpeed::Fast2x,
        pause_on_stop: true,
        recent_paths: vec![PathBuf::from("/tmp/recent.json")],
    };
    full.save_to(&settings_path).unwrap();
    save_last_open_dir_to(&settings_path, Path::new("/tmp/new-folder")).unwrap();

    let updated = GuiSettings::load_from(&settings_path);
    assert_eq!(
        updated.last_open_dir.as_deref(),
        Some(Path::new("/tmp/new-folder"))
    );
    assert_eq!(updated.density, Density::Compact);
    assert!(!updated.dark_mode);
    assert_eq!(updated.canvas_backdrop, CanvasBackdrop::MachineAmber);
    assert_eq!(updated.cloth_color, full.cloth_color);
    assert!(updated.auto_reload_folder);
    assert!(!updated.live_watch);
    assert_eq!(updated.playback_speed, PlaybackSpeed::Fast2x);
    assert_eq!(
        updated.recent_paths,
        vec![PathBuf::from("/tmp/recent.json")]
    );
}

#[test]
fn merge_reloaded_disk_designs_preserves_order_labels_and_shv_color_overrides() {
    let prev_beta = DiskDesignInput {
        slot: 1,
        source: PathBuf::from("b.json"),
        label: "CustomBeta".to_owned(),
        design: {
            let mut d = sample_design("Beta", 100);
            d.threads[0] = d.threads[0].with_shv_override(3).unwrap();
            d
        },
    };
    let prev_alpha = DiskDesignInput {
        slot: 2,
        source: PathBuf::from("a.json"),
        label: "Alpha".to_owned(),
        design: sample_design("Alpha", 100),
    };
    let reloaded = vec![
        DiskDesignInput {
            slot: 1,
            source: PathBuf::from("a.json"),
            label: "Alpha".to_owned(),
            design: sample_design("Alpha", 100),
        },
        DiskDesignInput {
            slot: 2,
            source: PathBuf::from("b.json"),
            label: "Beta".to_owned(),
            design: sample_design("Beta", 100),
        },
        DiskDesignInput {
            slot: 3,
            source: PathBuf::from("c.json"),
            label: "Gamma".to_owned(),
            design: sample_design("Gamma", 100),
        },
    ];

    let merged = merge_reloaded_disk_designs(reloaded, &[prev_beta, prev_alpha]);
    let sources: Vec<&Path> = merged.iter().map(|d| d.source.as_path()).collect();
    assert_eq!(
        sources,
        vec![
            Path::new("b.json"),
            Path::new("a.json"),
            Path::new("c.json")
        ]
    );
    let slots: Vec<u8> = merged.iter().map(|d| d.slot).collect();
    assert_eq!(slots, vec![1, 2, 3]);
    assert_eq!(merged[0].label, "CustomBeta");
    assert!(merged[0].design.threads[0].has_shv_override());
    assert_eq!(merged[0].design.threads[0].shv_color().index, 3);
}

#[test]
fn density_scales_secondary_text_and_limits_label_selection() {
    let ctx = egui::Context::default();
    for (density, size, small) in [
        (Density::Compact, 13.0, 12.0),
        (Density::Comfortable, 15.0, 13.0),
        (Density::Spacious, 17.0, 15.0),
    ] {
        apply_studio_visuals(&ctx, true, density);
        let style = ctx.global_style();
        assert!(!style.interaction.selectable_labels);
        assert_eq!(egui::TextStyle::Small.resolve(&style).size, small);
        for role in [
            egui::TextStyle::Body,
            egui::TextStyle::Button,
            egui::TextStyle::Monospace,
        ] {
            assert_eq!(role.resolve(&style).size, size);
        }
    }
}

fn check_narrow_layout(app: &mut Designer1App) {
    let ctx = egui::Context::default();
    ctx.set_fonts(build_font_definitions());
    let theme = StudioTheme::for_mode(app.dark_mode);
    for density in Density::ALL {
        apply_studio_visuals(&ctx, app.dark_mode, density);
        // Minimum window with the inspector at its widest and narrowest, plus desktop.
        for width in [408.0, 598.0, 968.0] {
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 520.0))),
                ..Default::default()
            };
            let mut id = egui::Id::NULL;
            for _ in 0..3 {
                let _ = ctx.run_ui(raw.clone(), |ui| {
                    id = ui.id();
                    app.show_central_canvas(ui, &theme);
                });
            }
            ctx.memory(|mem| {
                let area = |name| mem.area_rect(id.with(name)).unwrap();
                let toolbar = area("path_view_toolbar");
                let scrubber = area("canvas_scrubber_pill");
                for rect in [toolbar, scrubber] {
                    assert!(
                        rect.left() >= 0.0 && rect.right() <= width,
                        "{density:?} {width}: {rect:?}"
                    );
                }
                let badge = id.with("canvas_top_left_badge");
                if mem
                    .areas()
                    .is_visible(&egui::LayerId::new(egui::Order::Middle, badge))
                {
                    assert!(!toolbar.intersects(mem.area_rect(badge).unwrap()));
                }
                if !app.embroidery.enabled
                    && app.path_view.color_mode == CanvasColorMode::LengthHeatmap
                {
                    assert!(area("canvas_heatmap_legend").bottom() < scrubber.top());
                }
            });
        }
        let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
            // 310-point inspector less the panel margins and border.
            ui.set_width(288.0);
            app.show_inspector(ui, &ctx, &theme);
            assert!(
                ui.min_rect().width() <= 289.0,
                "{density:?} {:?}",
                ui.min_rect()
            );
        });
    }
}

#[test]
fn headless_ui_renders_loaded_folder_dark_light_heatmap_and_gotek_preview() {
    use crate::disk::DiskExportOptions;

    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("project");
    fs::create_dir_all(&folder).unwrap();

    let sample_json = r##"{
        "threadlist": [
            {"color": "#dc2626", "description": "Red", "catalog_number": null, "brand": null},
            {"color": "#2563eb", "description": "Blue", "catalog_number": null, "brand": null}
        ],
        "stitches": [
            [0.0, 0.0, "JUMP"],
            [40.0, 0.0, "STITCH"],
            [40.0, 40.0, "STITCH"],
            [40.0, 40.0, "COLOR_CHANGE"],
            [80.0, 40.0, "STITCH"],
            [80.0, 80.0, "STITCH"],
            [80.0, 80.0, "END"]
        ]
    }"##;
    let alpha_path = folder.join("alpha.json");
    let beta_path = folder.join("beta.json");
    fs::write(&alpha_path, sample_json).unwrap();
    fs::write(&beta_path, sample_json).unwrap();

    let disk_dir = dir.path().join("disk_export");
    fs::create_dir_all(&disk_dir).unwrap();
    let mut app = Designer1App::default();
    app.load_folder(folder.clone());
    assert_eq!(app.disk_designs.len(), 2);

    let export =
        export_disk_from_designs(&disk_dir, &app.disk_designs, &DiskExportOptions::default())
            .unwrap();
    let slot_img = dir.path().join("slot01.img");
    create_designer_disk_image(&disk_dir, &export.written_files, &slot_img, None).unwrap();
    let blank_img = dir.path().join("blank.img");
    crate::gotek::create_blank_image(&blank_img, Some("BLANK")).unwrap();
    let blank_bytes = fs::read(&blank_img).unwrap();
    let bank_path = dir.path().join("bank.img");
    let mut bank_bytes = vec![0u8; 3_145_728];
    bank_bytes[..blank_bytes.len()].copy_from_slice(&blank_bytes);
    fs::write(&bank_path, bank_bytes).unwrap();
    write_slot(&bank_path, 1, &slot_img).unwrap();

    let ctx = egui::Context::default();
    ctx.set_fonts(build_font_definitions());
    let raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1360.0, 860.0))),
        ..Default::default()
    };

    app.dark_mode = true;
    app.apply_visuals(&ctx);
    app.path_view.color_mode = CanvasColorMode::ThreadRgb;
    let _ = ctx.run_ui(raw.clone(), |ui| app.show_app_ui(ui));

    app.dark_mode = false;
    app.apply_visuals(&ctx);
    app.path_view.color_mode = CanvasColorMode::LengthHeatmap;
    let _ = ctx.run_ui(raw.clone(), |ui| app.show_app_ui(ui));

    app.remap_thread_shv_color(0, Some(5));
    assert_eq!(app.design.as_ref().unwrap().threads[0].shv_color().index, 5);
    app.reset_all_thread_overrides();
    assert!(!app.design.as_ref().unwrap().threads[0].has_shv_override());

    let before = app.visible_stitches;
    app.jump_to_adjacent_stop(-1);
    assert!(app.visible_stitches < before);
    app.jump_to_adjacent_stop(1);
    assert_eq!(app.visible_stitches, before);

    check_narrow_layout(&mut app);
    app.embroidery.enabled = true;
    check_narrow_layout(&mut app);
    app.embroidery.enabled = false;
    app.inspector_tab = InspectorTab::Gotek;
    app.gotek_device_path = bank_path.display().to_string();
    app.gotek_slot = 1;
    app.gotek_slot_inspection = Some(inspect_slot(&bank_path, 1).unwrap());
    let _ = ctx.run_ui(raw.clone(), |ui| app.show_app_ui(ui));

    check_narrow_layout(&mut app);
    let entry = app.gotek_slot_inspection.as_ref().unwrap().menus[0].designs[0].clone();
    app.preview_gotek_slot_design(&bank_path, 1, &entry);
    assert!(app.stashed_folder.is_some());
    assert!(app.gotek_preview_source.is_some());
    let _ = ctx.run_ui(raw, |ui| app.show_app_ui(ui));

    app.restore_stashed_folder();
    assert!(app.disk_root.is_some());
    assert!(app.stashed_folder.is_none());
}

fn drag_stitcher(app: &mut Designer1App, from: &str, to: &str, offset: Vec2) {
    app.inspector_tab = InspectorTab::Stitcher;
    app.embroidery.enabled = app.embroidery.gpu.is_some();
    let ctx = egui::Context::default();
    ctx.set_fonts(build_font_definitions());
    app.apply_visuals(&ctx);
    let sidecar = sidecar_recipe_path(&app.active_svg_path().unwrap());
    let saved = fs::read(&sidecar).ok();
    let mut frame = |events| {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1360.0, 900.0))),
                events,
                ..Default::default()
            },
            |ui| app.show_app_ui(ui),
        )
    };
    frame(vec![]);
    let out = frame(vec![]);
    let locate = |label: &str| {
        out.shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"))
    };
    let a = locate(from);
    let b = locate(to) + offset;
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    frame(vec![egui::Event::PointerMoved(a), button(a, true)]);
    frame(vec![egui::Event::PointerMoved(a.lerp(b, 0.35))]);
    let moving = frame(vec![egui::Event::PointerMoved(b)]);
    assert_eq!(fs::read(&sidecar).ok(), saved);
    frame(vec![button(b, false)]);
    if matches!(from, "S" | "E") {
        // The fixed end of the leader must be the actual stitch after
        // release, even when the handle label is offset to avoid overlap.
        let color = if from == "S" {
            Color32::from_rgb(0, 121, 82)
        } else {
            Color32::from_rgb(191, 47, 58)
        };
        let leader = |frame: &egui::FullOutput| {
            frame
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::LineSegment { points, stroke }
                        if stroke.color == color && stroke.width == 2.0 =>
                    {
                        Some(*points)
                    }
                    _ => None,
                })
                .expect("missing route leader")
        };
        let [predicted, pointer] = leader(&moving);
        let [actual, _] = leader(&frame(vec![]));
        assert!(pointer.distance(b) < 1.0);
        assert!(
            predicted.distance(actual) < 1.0,
            "{from}: predicted {predicted:?}, actual {actual:?}"
        );
    }
}

#[test]
fn loop_preview_matches_release_in_tilted_view() {
    let Some(gpu) = preview_gpu() else { return };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.svg");
    fs::write(&path, r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="40mm" viewBox="0 0 60 40">
        <path id="loop" d="M 10 10 H 45 V 30 H 10 Z" fill="none" stroke="#ff0000" stroke-width="0.4"/>
    </svg>"##).unwrap();
    let mut app = Designer1App::default();
    app.embroidery.gpu = Some(gpu);
    app.open_path(path);
    let before = app.svg_report.as_ref().unwrap().elements[0].endpoints;
    drag_stitcher(&mut app, "S", "S", Vec2::new(175.0, 45.0));
    assert_ne!(
        before,
        app.svg_report.as_ref().unwrap().elements[0].endpoints
    );
}

#[test]
fn drag_previews_fill_corners_and_open_path_reversal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("routes.svg");
    fs::write(&path, r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="40mm" viewBox="0 0 60 40">
        <rect id="fill" x="10" y="5" width="30" height="20" fill="#0000ff"/>
        <path id="line" d="M 10 30 H 40" fill="none" stroke="#ff0000" stroke-width="0.4"/>
    </svg>"##).unwrap();
    let mut app = Designer1App::default();
    app.open_path(path.clone());
    app.path_view.hoop_preset = HoopPreset::Standard100;
    drag_stitcher(&mut app, "E", "S", Vec2::new(15.0, 15.0));
    drag_stitcher(&mut app, "S", "S", Vec2::new(95.0, 50.0));
    app.selected_svg_element = Some("line".into());
    drag_stitcher(&mut app, "E", "S", Vec2::new(15.0, 15.0));
    assert!(app.error.is_none(), "{:?}", app.error);
}

#[test]
fn satin_handles_snap_independently_and_reload() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("satin.svg");
    fs::write(&path, r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="40mm" viewBox="0 0 60 40">
        <path id="bar" d="M 10 20 H 40" fill="none" stroke="#ff0000" stroke-width="1.6"/>
    </svg>"##).unwrap();
    let mut app = Designer1App::default();
    app.open_path(path.clone());
    app.path_view.hoop_preset = HoopPreset::Standard100;
    drag_stitcher(&mut app, "S", "S", Vec2::new(0.0, 20.0));
    drag_stitcher(&mut app, "E", "E", Vec2::new(210.0, 0.0));
    assert!(app.error.is_none(), "{:?}", app.error);
    let report = compile_svg_file(&path, &app.load_options(), None).unwrap();
    let ov = &report.recipe.elements["bar"];
    assert!((ov.start_mm.unwrap()[0] - 10.0).abs() < 0.1);
    assert!((ov.end_mm.unwrap()[0] - 40.0).abs() < 0.1);
    let [start, end] = report.elements[0].endpoints.unwrap();
    assert!(end.0 - start.0 > 290);
    assert_eq!(app.path_view.pan, Vec2::ZERO);
}

#[test]
fn stitcher_drags_loop_handle_and_order_without_panning() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("objects.svg");
    fs::write(&path, r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="40mm" viewBox="0 0 60 40">
        <path id="loop" d="M 5 5 H 25 V 25 H 5 Z" fill="none" stroke="#ff0000" stroke-width="0.4"/>
        <rect id="fill" x="30" y="5" width="20" height="20" fill="#0000ff"/>
    </svg>"##).unwrap();
    let mut app = Designer1App::default();
    app.open_path(path.clone());
    let threads = &mut app.design.as_mut().unwrap().threads;
    threads[0] = threads[0].with_shv_override(3).unwrap();
    drag_stitcher(&mut app, "S", "S", Vec2::new(90.0, 0.0));
    let grip = |i| format!("{} {i}", icons::DOTS_SIX_VERTICAL);
    drag_stitcher(&mut app, &grip(1), &grip(2), Vec2::ZERO);
    assert_eq!(app.path_view.pan, Vec2::ZERO);
    assert!(app.error.is_none(), "{:?}", app.error);
    let saved = crate::svg::load_sidecar_recipe(&path).unwrap().unwrap();
    assert!(saved.elements["loop"].start_mm.unwrap()[0] > 10.0);
    assert_eq!(saved.sewing_order, ["fill", "loop"]);
    assert_eq!(app.design.as_ref().unwrap().threads[1].shv_color().index, 3);
    assert_eq!(app.selected_svg_element.as_deref(), Some("loop"));
    assert!(validate_generated_shv(app.shv_bytes.as_ref().unwrap()).is_ok());
}

#[test]
fn headless_ui_renders_svg_stitcher_and_saves_sidecar_recipe() {
    let dir = tempfile::tempdir().unwrap();
    let svg_path = dir.path().join("studio_sample.svg");
    let svg_src = r##"<svg xmlns="http://www.w3.org/2000/svg" width="60mm" height="40mm" viewBox="0 0 60 40">
  <path id="badge_fill" d="M 4 4 H 28 V 36 H 4 Z M 11 12 V 28 H 21 V 12 Z" fill="#dc2626" fill-rule="evenodd" />
  <g id="satin_stripe" stroke="#0e5fbb" fill="none">
<path d="M 32 8 C 38 6, 48 6, 54 10" stroke-width="0.6" />
<path d="M 32 14 C 38 12, 48 12, 54 16" stroke-width="0.6" />
<path d="M 43 5 L 43 16" stroke-width="0.4" />
  </g>
  <path id="run_border" d="M 32 22 L 54 22 L 54 34 L 32 34" fill="none" stroke="#16a34a" stroke-width="0.5" />
  <text id="monogram" x="34" y="30" font-size="6" fill="#111827">D1</text>
</svg>"##;
    fs::write(&svg_path, svg_src).unwrap();

    let mut app = Designer1App::default();
    app.open_path(svg_path.clone());
    assert!(app.error.is_none(), "unexpected error: {:?}", app.error);
    let initial_report = app
        .svg_report
        .as_ref()
        .expect("svg_report should be populated");
    assert!(initial_report.elements.len() >= 4);
    assert!(app.shv_bytes.is_some());
    assert!(app.selected_svg_element.is_some());

    let ctx = egui::Context::default();
    ctx.set_fonts(build_font_definitions());
    let raw = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1360.0, 860.0))),
        ..Default::default()
    };

    app.inspector_tab = InspectorTab::Stitcher;
    app.dark_mode = true;
    app.apply_visuals(&ctx);
    let _ = ctx.run_ui(raw.clone(), |ui| app.show_app_ui(ui));

    app.dark_mode = false;
    app.apply_visuals(&ctx);
    app.selected_svg_element = Some("satin_stripe".to_owned());
    let _ = ctx.run_ui(raw.clone(), |ui| app.show_app_ui(ui));

    app.selected_svg_element = Some("badge_fill".to_owned());
    check_narrow_layout(&mut app);
    let mut recipe = app.svg_report.as_ref().unwrap().recipe.clone();
    recipe
        .elements
        .entry("run_border".to_owned())
        .or_default()
        .kind = Some(StitchKindChoice::Bean);
    recipe
        .elements
        .entry("badge_fill".to_owned())
        .or_default()
        .angle_deg = Some(45.0);
    app.apply_svg_recipe_edit(recipe);
    app.add_standalone_lettering_block();
    let _ = ctx.run_ui(raw, |ui| app.show_app_ui(ui));

    assert!(
        app.error.is_none(),
        "unexpected error after edit: {:?}",
        app.error
    );
    let sidecar = sidecar_recipe_path(&svg_path);
    assert!(sidecar.is_file(), "missing sidecar {}", sidecar.display());
    let saved = crate::svg::load_sidecar_recipe(&svg_path).unwrap().unwrap();
    assert_eq!(
        saved.elements.get("run_border").and_then(|o| o.kind),
        Some(StitchKindChoice::Bean)
    );
    assert_eq!(saved.extra_lettering.len(), 1);
    let shv = app.shv_bytes.as_ref().unwrap();
    assert!(validate_generated_shv(shv).is_ok());
}

#[test]
fn studio_supports_external_formats_transforms_density_undo_and_single_gotek() {
    let dir = tempfile::tempdir().unwrap();

    // 1. Export a sample design to .pes and open it directly in Designer 1 Studio.
    let mut wide = sample_design("Banner", 100);
    wide.points = vec![
        crate::model::StitchPoint { x: -900, y: 0, command: StitchCommand::Jump },
        crate::model::StitchPoint { x: -900, y: -200, command: StitchCommand::Stitch },
        crate::model::StitchPoint { x: 900, y: -200, command: StitchCommand::Stitch },
        crate::model::StitchPoint { x: 900, y: 200, command: StitchCommand::Stitch },
        crate::model::StitchPoint { x: -900, y: 200, command: StitchCommand::Stitch },
        crate::model::StitchPoint { x: -900, y: 0, command: StitchCommand::End },
    ];
    let pes_path = dir.path().join("banner.pes");
    fs::write(&pes_path, write_pes(&wide).unwrap()).unwrap();

    let mut app = Designer1App::default();
    app.open_path(pes_path);
    assert!(app.error.is_none(), "PES load error: {:?}", app.error);
    assert_eq!(app.active_slot_badge(), "PES");
    assert!(app.design.is_some());

    // Non-destructive 90° rotation + basting box works on external formats and SHV.
    let before_stops = app.design.as_ref().unwrap().threads.len();
    app.transform.rotate_deg = 90.0;
    app.transform.basting_box = Some(crate::transform::BastingBoxOptions::default());
    app.reapply_transform();
    assert!(app.error.is_none(), "transform error: {:?}", app.error);
    let after = app.design.as_ref().unwrap();
    assert_eq!(after.threads.len(), before_stops + 1);
    assert!(after.stats().height > after.stats().width);
    assert!(validate_generated_shv(app.shv_bytes.as_ref().unwrap()).is_ok());

    // Direct single-design Gotek write becomes ready when a bank image is selected.
    let bank_path = dir.path().join("bank.img");
    fs::write(&bank_path, vec![0u8; 1_572_864]).unwrap();
    app.gotek_device_path = bank_path.display().to_string();
    assert!(app.can_write_gotek_slot());

    // Density heatmap + commercial thread brand UI renders cleanly across all narrow widths.
    app.thread_brand = ThreadBrand::Isacord;
    app.path_view.color_mode = CanvasColorMode::DensityHeatmap;
    check_narrow_layout(&mut app);

    // 2. Stitcher Undo / Redo + Remove Overlaps.
    let svg_path = dir.path().join("overlap.svg");
    fs::write(
        &svg_path,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="50mm" height="50mm" viewBox="0 0 50 50">
          <rect id="bg" x="5" y="5" width="40" height="40" fill="#1e3a8a" />
          <rect id="fg" x="15" y="15" width="20" height="20" fill="#ef4444" />
        </svg>"##,
    )
    .unwrap();
    app.open_path(svg_path);
    assert!(!app.recipe_undo.can_undo());
    let initial_stitches = app.design.as_ref().unwrap().stats().stitches;

    let mut recipe = app.svg_report.as_ref().unwrap().recipe.clone();
    recipe.remove_overlaps = true;
    app.apply_svg_recipe_edit(recipe);
    assert!(app.recipe_undo.can_undo());
    let reduced_stitches = app.design.as_ref().unwrap().stats().stitches;
    assert!(
        reduced_stitches < initial_stitches,
        "remove_overlaps should reduce stitch count: {reduced_stitches} vs {initial_stitches}"
    );

    app.undo_svg_recipe();
    assert!(app.recipe_undo.can_redo());
    assert_eq!(
        app.design.as_ref().unwrap().stats().stitches,
        initial_stitches
    );

    app.redo_svg_recipe();
    assert_eq!(
        app.design.as_ref().unwrap().stats().stitches,
        reduced_stitches
    );
}
