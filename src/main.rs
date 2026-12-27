mod addons;
mod battle;
mod book;
mod camera;
mod camp;
mod change;
mod chart;
mod controls;
mod damage;
mod desktop;
mod game;
mod iv;
mod iv_art;
mod manager;
mod mapper;
mod mido;
mod mods;
mod motion;
mod options;
mod packages;
mod pages;
mod play_log;
mod presence;
mod projection;
mod quest;
mod saves;
mod settings;
mod setup;
mod shop;
mod smirk;
mod status;
mod stock;
mod targets;
mod town;
mod ui;
mod unite;
use ::mido::{i18n, presenter, scene};
use options::Options;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{BufWriter, Write},
    path::Path,
};
use zakuro_common::Screen;
use zakuro_core::{replay::Replay, FrameOutcome};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
fn developer_env(k: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(format!("MASAKADO_{k}"))
}
fn save(path: &Path, (pixels, w, h): &zakuro_core::Screen) -> Result<()> {
    let mut f = BufWriter::new(fs::File::create(path)?);
    write!(f, "P6\n{w} {h}\n255\n")?;
    for p in pixels.chunks_exact(4) {
        f.write_all(&p[..3])?
    }
    f.flush()?;
    Ok(())
}
fn run() -> Result<()> {
    if std::env::args_os().any(|arg| arg == "--prepare") {
        return setup::prepare();
    }
    // Never open a dialog for command-line, verification or replay jobs.
    let (mut o, code) = if std::env::args_os().len() == 1 {
        let Some((path, code)) = setup::standalone()? else {
            return Ok(());
        };
        (
            Options::parse(Some(path))?.ok_or("Missing launch options")?,
            code,
        )
    } else {
        let Some(o) = Options::parse(None)? else {
            return Ok(());
        };
        let code = iv::verify(&o.game)?;
        (o, code)
    };
    o.addons.check(false)?;
    if o.verify {
        packages::Active::load(&o)?;
        return Ok(());
    }
    // Keep the lock until guest archives and their remaining file handles close.
    let _session = saves::Session::acquire(&o.data)?;
    while let Some(restart) = play(&o, &code)? {
        // The old guest, file handles, SDL window and renderer are now gone.
        // Keep the profile locked across the directory swap and next boot.
        if let Restart::Restore(restore) = restart {
            restore.commit(&o.data)?;
        }
        let next = Options::parse(Some(o.game.clone()))?.ok_or("Missing launch options")?;
        if next.data != o.data || next.game != o.game {
            return Err("Profile or game changed during restart".into());
        }
        o = next;
        o.manage_mods = false;
        println!("restarting");
    }
    Ok(())
}

enum Restart {
    Restore(saves::Prepared),
    Mods,
}
fn play(o: &Options, code: &[u8]) -> Result<Option<Restart>> {
    if !o.headless && o.replay.is_none() && !o.console {
        if let Some(id) = saves::backup(&o.data)? {
            println!("startup_backup={id}");
        }
    }
    presenter::run_with_software(|renderer, startup| {
        let mut desktop = (!o.headless)
            .then(|| desktop::Desktop::new(o, renderer))
            .transpose()?;
        startup.opened(desktop.as_ref().is_some_and(|d| d.shared.is_some()));
        play_session(o, code, &mut desktop, startup, renderer)
    })
}

fn play_session(
    o: &Options,
    code: &[u8],
    desktop: &mut Option<desktop::Desktop>,
    startup: &mut presenter::Startup,
    renderer: presenter::Renderer,
) -> Result<Option<Restart>> {
    let creator = desktop.as_ref().map(|d| d.canvas.texture_creator());
    let mut pictures = desktop::Pictures::default();
    let mut layer = None;
    let mut overlay = None;
    let mut replay = o.replay.as_deref().map(Replay::open).transpose()?;
    let clock = replay.as_ref().map(Replay::clock).or(o.clock);
    fs::create_dir_all(&o.data)?;
    let capture = o.data.join("captures");
    if !o.dump.is_empty() {
        fs::create_dir_all(&capture)?
    }
    let mut active = packages::Active::load(o)?;
    if let Some(e) = active.selection.failure() {
        log::warn!("Mods skipped: {e}");
    }
    let hardware = renderer != presenter::Renderer::Software;
    let pack = if !hardware || o.safe_mode || active.selection.failure().is_some() {
        None
    } else {
        o.prefs.mods.pack_with(
            &o.data,
            active.textures.as_ref(),
            &mut active.live_textures,
            Some(o.resolution),
        )?
    };
    let mut s = iv::boot(
        o,
        &mut active,
        clock,
        code,
        desktop.as_ref().and_then(|d| d.shared.clone()),
        hardware,
    )?;
    let scene = scene::Scene::begin(o.headless && o.replay.is_some(), developer_env, &mut s)?;
    let mut pcm = Sha256::new();
    let mut audio = 0;
    let mut between = 0;
    let mut trace = if o.trace {
        Some(BufWriter::new(fs::File::create(o.data.join("trace.tsv"))?))
    } else {
        None
    };
    if let Some(f) = &mut trace {
        writeln!(
            f,
            "frame\tpc\tstate\tmacca\texp\tap\tdirect\tinterpreted\tbetween\tpage\trow\tbuttons\ttouch"
        )?
    }
    // The desktop compositor samples the transfer in its native orientation.
    // Skip the extra full-size upright copies for both endpoints and screens.
    // Diagnostic and headless captures still need standalone images.
    if hardware && desktop.is_some() && !o.console {
        s.gpu.compose_transfers();
    }
    let mut ui = ui::Ui::with_pack(
        s.title.as_ref().filter(|_| !o.console),
        o.aspect,
        pack.clone(),
    )?;
    if pack.is_some() && o.prefs.text_locale == "en" {
        s.gpu.set_dialogue_sheets(mods::DIALOGUE);
    }
    if !o.console && o.aspect != projection::BASE {
        s.gpu.sprite_transform = Some((projection::BASE / o.aspect, projection::sprites));
    }
    s.gpu.set_texture_pack(pack.clone());
    ui.localize(
        o.prefs.ui_locale,
        o.prefs.text_locale,
        std::mem::take(&mut active.ui),
        active.typeface.take(),
    );
    if let Some(d) = desktop.as_mut() {
        d.open_settings |= o.manage_mods || active.selection.failure().is_some();
        d.live_textures = active.live_textures;
        d.mod_selection = active.selection;
    }
    ui.smooth_fonts(o.prefs.smooth_fonts);
    ui.show_alignment(o.prefs.show_alignment);
    ui.undub = o.prefs.mods.japanese;
    ui.bindings(o.prefs.bindings);
    let mut view = game::View::read(&s.memory);
    let mut file_menu = None;
    // Only for someone actually playing, never for replays or headless jobs.
    let mut presence = (desktop.is_some() && replay.is_none() && !o.console)
        .then(presence::Presence::from_env)
        .flatten();
    let mut controls = controls::Controls::default();
    let mut camera = controls::Camera::default();
    let mut orbit = ::mido::camera::Camera::new();
    let mut mapper = mapper::Mapper::default();
    let mut last_audio = None;
    let mut metrics = ::mido::metrics::Trace::open(
        &o.data,
        desktop.is_some() && replay.is_some() && o.frames != u64::MAX,
    )?;
    let mut timing = if desktop.is_some() && developer_env("TIMING").is_some() {
        let mut f = BufWriter::new(fs::File::create(o.data.join("timing.tsv"))?);
        writeln!(f,"frame\tpage\tbetween\tdump\tguest_us\tview_audio_us\tui_us\twork_us\tpresent_us\treserve_ms\tstarved\tskipped\tlate\tinput_us\tcompose_us\tsdl_copy_us\textra\tui_revision\taudio_gap_us\taudio_frames\tavailable_bytes\tratio_ppm\tmidpoint")?;
        Some(f)
    } else {
        None
    };
    // Keep the original framing of the logo and decoded movies. Movie
    // decoding can overlap setup of the next scene's widescreen camera.
    let layout_for = |view: &game::View, m: &zakuro_core::memory::Memory| {
        if !o.console && (matches!(view, game::View::Title { .. }) || game::movie(m)) {
            projection::BASE
        } else {
            o.aspect
        }
    };
    let mut layout = layout_for(&view, &s.memory);
    let mut restart = None;
    let mut completed = scene.start;
    let mut faults = Vec::new();
    for frame in scene.start + 1..=o.frames {
        let mut started = std::time::Instant::now();
        let live = if let Some(d) = desktop.as_mut() {
            // Only the non-interactive boot sequence may be retried.
            startup.frame(frame);
            if let Some(t) = &mut d.stages {
                *t = [0; 4];
            }
            let field = replay.is_none() && !o.console && controls::Camera::field(&view);
            let Some(mut i) = d.poll(layout, field, controls::Camera::attack(&view))? else {
                break;
            };
            if std::mem::take(&mut d.open_settings) && replay.is_none() && !o.console {
                startup.interactive();
                match d.pause_menu(&mut ui, o, &mut s)? {
                    settings::Exit::Resume => (),
                    settings::Exit::Quit => break,
                    settings::Exit::Restart => {
                        restart = Some(Restart::Mods);
                        break;
                    }
                    settings::Exit::Restore(name) => {
                        restart = Some(Restart::Restore(name));
                        break;
                    }
                }
                last_audio = None;
                controls = controls::Controls::default();
                i = Default::default();
                started = std::time::Instant::now();
            }
            if replay.is_none() && (i != Default::default() || d.clicked || d.mapper) {
                startup.interactive();
            }
            d.request_sample(&mut s.gpu);
            i
        } else {
            Default::default()
        };
        let mut input = replay.as_mut().map(|r| r.input(frame - 1)).unwrap_or(live);
        if !o.raw && !o.console {
            let device = desktop.as_ref().filter(|d| !d.peek && replay.is_none());
            let pointer = device.and_then(|d| d.pointer).map(|(x, y)| {
                (
                    0.5 + (x - 0.5) * (layout / projection::WIDE).max(1.),
                    0.5 + (y - 0.5) * (projection::WIDE / layout).max(1.),
                )
            });
            let click = device
                .filter(|d| d.clicked)
                .and_then(|d| ui.hit(pointer?, d.inspect));
            let drag = pointer.filter(|_| device.is_some_and(|d| d.mouse_held));
            if device.is_some_and(|d| d.mapper) {
                input
                    .buttons
                    .insert(zakuro_core::services::hid::PadState::ZL);
            }
            let gesture =
                device.filter(|d| !d.inspect && !d.mapper && pointer.is_some() && click.is_none());
            let mapped = mapper.apply(&view, &mut input, click, drag);
            if !mapped {
                controls.apply(&view, &mut input, click);
            }
            let (dx, attack) = gesture
                .filter(|_| !mapped)
                .map_or((0., false), |d| (d.look, d.clicked));
            // The pause menu can change the mode during the session.
            let free = desktop
                .as_ref()
                .map_or(o.prefs.camera.free_camera, desktop::Desktop::free_camera);
            let field = !mapped && controls::Camera::field(&view) && input.touch.is_none();
            let motion = device.map_or(Default::default(), |d| d.motion);
            orbit.update(free, field, &input, motion);
            if free {
                camera = Default::default();
            } else {
                let turn = input.c_stick_x;
                camera.apply(&view, &mut input, turn, dx, attack);
            }
        }
        if !o.console {
            s.gpu.immediate_transform = match &view {
                game::View::Battle(_) => Some((ui.action_label_y(), ui::observe_battle)),
                // The first battle caption arrives while the outgoing placement
                // grid is still on screen. Move it before the party returns.
                game::View::RosterExit { sheet, .. } if sheet.summoning() => {
                    Some((ui.action_label_y(), |y, regs, vs, vertices| {
                        projection::sheet_footer(y, regs, vs, vertices);
                        ui::observe_battle(y, regs, vs, vertices);
                    }))
                }
                game::View::RosterExit { .. } => Some((o.aspect, projection::sheet_footer)),
                game::View::Field(..) => Some((o.aspect, ui::observe_field)),
                game::View::Hidden | game::View::Actions(_) | game::View::Choice { .. } => {
                    Some((o.aspect, ui::observe_dialogue))
                }
                game::View::Shop(v) if v.fitting || v.equipment => {
                    Some((o.aspect, projection::outfit))
                }
                game::View::Book(_) => Some((o.aspect, projection::profile::<true>)),
                _ if ui::sheet(&view)
                    || matches!(&view, game::View::Mido(v) if v.tag == "fusion_open") =>
                {
                    Some((o.aspect, projection::profile::<false>))
                }
                _ => None,
            };
            let aspect = if matches!(view, game::View::Title { .. }) {
                projection::BASE
            } else {
                o.aspect
            };
            s.recompiled.as_mut().unwrap().plugin_state().unwrap().0[0] =
                u64::from(aspect.to_bits());
        }
        s.set_input(input);
        let input_us = timing.as_ref().map_or(0, |_| started.elapsed().as_micros());
        let outcome = s.run_frame();
        let guest_end = std::time::Instant::now();
        if outcome != FrameOutcome::Completed {
            return Err(format!("{outcome:?} at {frame}").into());
        }
        if let Some(k) = s.keyboard_request() {
            s.answer_keyboard("Flynn", k.buttons.len().saturating_sub(1))
        }
        completed = frame;
        if !o.console || o.trace {
            view.refresh(&s.memory, &mut file_menu);
            mapper.sync(&mut view);
            if let Some(p) = &mut presence {
                p.update(&view);
            }
            layout = layout_for(&view, &s.memory);
            if !o.console {
                ui.inspect(
                    frame,
                    &view,
                    desktop.as_ref().is_some_and(|d| d.inspect),
                    input.buttons,
                );
                if let Some(title) = s.title.as_ref() {
                    ui.prepare(title, &view, &s.memory, frame)
                }
            }
        }
        let current = s.memory.fault_summary();
        if current != faults {
            if current.len() != faults.len() {
                eprintln!("fault_frame={frame} faults={current:?}");
            }
            faults = current;
        }
        between += s.shows_between() as u64;
        if let Some(f) = &mut trace {
            let state = s.memory.plain_read32(0x43e2ac).unwrap_or_default();
            let read = |off| {
                if (0x08000000..0x10000000).contains(&state) {
                    s.memory.plain_read32(state + off).unwrap_or_default()
                } else {
                    0
                }
            };
            writeln!(
                f,
                "{frame}\t{:08x}\t{state:08x}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:x}\t{:?}",
                s.cpu.current_pc(),
                read(0x8c),
                read(0xc0),
                read(0x9870),
                s.recompiled_instructions,
                s.interpreted_instructions,
                s.shows_between() as u8,
                view.tag().0,
                view.tag().1,
                input.buttons.bits(),
                input.touch
            )?;
        }
        let samples = s.take_audio();
        audio += samples.len();
        if let Some(d) = desktop.as_mut() {
            d.fast_forward(!o.raw && !o.console && view.fast_forward(input.buttons))?;
            d.push_audio(&samples)?;
        }
        if o.headless || o.trace {
            for sample in samples.as_flattened() {
                pcm.update(sample.to_le_bytes());
            }
        }
        let dump = o.dump.contains(&frame);
        let audio_end = std::time::Instant::now();
        let mut ui_us = 0;
        if desktop
            .as_mut()
            .map_or(!o.console && dump, |d| d.draw_frame(started, dump))
        {
            let peek = desktop.as_ref().is_some_and(|d| d.peek);
            if !peek && !o.console {
                ui.impact_frame(&view, &mut s);
                ui.update(
                    &view,
                    frame,
                    desktop.as_ref().and_then(|d| d.gamepad()).or_else(|| {
                        developer_env("TEST_GAMEPAD").map(|_| desktop::Legends::default())
                    }),
                );
            }
            ui_us = audio_end.elapsed().as_micros();
            let aspect = layout;
            let native = (!peek && !o.console && view != game::View::Hidden).then_some(&ui);
            if dump && !o.console {
                if let Some(d) = desktop.as_mut() {
                    d.capture = Some(capture.join(format!("screen-{frame}.ppm")))
                }
            }
            let rendered = if !peek && !o.console {
                match desktop.as_mut() {
                    Some(d) => {
                        let creator = creator.as_ref().unwrap();
                        let shown =
                            d.compose(&mut s, creator, &mut pictures, native, aspect, false)?;
                        if shown && d.sample_due() && s.gpu.next_sample() {
                            // The additional presentation shares a guest tick with
                            // the preceding frame. Capture it separately for motion QA.
                            if dump && developer_env("DUMP_EXTRA").is_some() {
                                d.capture = Some(capture.join(format!("extra-{frame}.ppm")));
                            }
                            d.compose(&mut s, creator, &mut pictures, native, aspect, true)?;
                        }
                        shown
                    }
                    None => false,
                }
            } else {
                false
            };
            if !rendered {
                let picture = if peek {
                    s.upright_screen(Screen::Bottom, false).unwrap_or_else(|| s.read_screen_scaled(Screen::Bottom))
                } else {
                    s.upright_screen(Screen::Top, s.shows_between())
                        .or_else(|| s.upright_screen(Screen::Top, false))
                        .unwrap_or_else(|| s.read_screen_scaled(Screen::Top))
                };
                if desktop.is_none() && !o.console && dump {
                    let path = capture.join(format!("screen-{frame}.ppm"));
                    if peek {
                        save(&path, &picture)?
                    } else {
                        let out = ui.capture(&picture, o.aspect, layout);
                        let (w, h) = (out.width(), out.height());
                        save(&path, &(std::sync::Arc::new(out.take()), w, h))?;
                    }
                }
                if let Some(d) = desktop.as_mut() {
                    d.draw(
                        creator.as_ref().unwrap(),
                        &mut layer,
                        &mut overlay,
                        native,
                        &picture.0,
                        picture.1,
                        picture.2,
                        if peek { 4. / 3. } else { aspect },
                    )?;
                }
            }
        }
        if o.console && o.dump.contains(&frame) {
            for (name, screen) in [("top", Screen::Top), ("bottom", Screen::Bottom)] {
                save(
                    &capture.join(format!("{name}-{frame}.ppm")),
                    &s.read_screen_scaled(screen),
                )?;
            }
        }
        scene.finish_frame(&o.data, &mut s, frame)?;
        if let Some(d) = desktop.as_mut() {
            if let Some(trace) = &mut metrics {
                use ::mido::metrics::{Scene, Tick};
                use game::View;
                let scene = match &view {
                    _ if game::movie(&s.memory) => Scene::Movie,
                    View::Field(chart, _) if chart.city() => Scene::World,
                    View::Field(..) => Scene::Field,
                    View::Battle(_) | View::Choice { battle: true, .. } => Scene::Combat,
                    View::Mido(_) | View::Scan(_) | View::Book(_) => Scene::Fusion,
                    View::Title { .. } | View::Files { saving: false, .. } => Scene::Boot,
                    View::Actions(_) | View::Choice { .. } => Scene::Dialogue,
                    View::Hidden => Scene::Other,
                    _ => Scene::Menu,
                };
                trace.record(
                    Tick {
                        frame,
                        scene,
                        between: s.shows_between(),
                        dump,
                        start: started,
                        guest_end,
                    },
                    &d.playback,
                    d.presented,
                )?;
            }
            if let Some(f) = &mut timing {
                let (work, submit, reserve, starved, skipped) = d.timing();
                let [compose, copy, extra, revision] = d.stages.unwrap_or_default();
                let guest = (guest_end - started).as_micros().saturating_sub(input_us);
                let view_audio = (audio_end - guest_end).as_micros();
                let gap = if samples.is_empty() {
                    0
                } else {
                    last_audio
                        .replace(audio_end)
                        .map_or(0, |prev| audio_end.duration_since(prev).as_micros())
                };
                let (available, ratio) = d.audio_timing();
                writeln!(
                    f,
                    concat!(
                        "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}",
                        "\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}"
                    ),
                    frame,
                    view.tag().0,
                    s.shows_between() as u8,
                    dump as u8,
                    guest,
                    view_audio,
                    ui_us,
                    work,
                    submit,
                    reserve,
                    starved,
                    skipped,
                    d.late,
                    input_us,
                    compose,
                    copy,
                    extra,
                    revision,
                    gap,
                    samples.len(),
                    available,
                    ratio,
                    d.midpoint() as u8
                )?;
            }
            d.pace(
                matches!(view, game::View::Hidden),
                (!dump).then_some(audio_end - started),
            )
        }
    }
    if let Some(trace) = metrics {
        trace.finish()?;
    }
    if let Some(t) = &mut timing {
        t.flush()?
    }
    if let Some(t) = &mut trace {
        t.flush()?
    }
    if let Some(h) = &mut s.hints {
        h.save()
    }
    if let Some(d) = desktop.as_ref() {
        d.summary();
    }
    ::mido::metrics::texture_summary(pack.as_deref());
    let stats = &s.recompiled.as_mut().unwrap().plugin_state().unwrap().0;
    println!("completed={} raw={} direct={} interpreted={} unmapped={} interpolated={between} cameras={} projections={} audio_samples={audio} pcm_sha256={}",completed,o.raw,s.recompiled_instructions,s.interpreted_instructions,s.memory.fault_summary().len(),stats[1],stats[2],if o.headless||o.trace{format!("{:x}",pcm.finalize())}else{"off".to_string()});
    if s.recompiled_instructions == 0
        && restart.is_none()
        && (o.headless || completed > scene.start)
    {
        return Err("No direct execution".into());
    }
    Ok(restart)
}
fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    if let Err(e) = run() {
        eprintln!("masakado: {e}");
        if std::env::args_os().len() == 1 {
            use sdl3::messagebox::{show_simple_message_box, MessageBoxFlag};
            let _ =
                show_simple_message_box(MessageBoxFlag::ERROR, "Masakado", &e.to_string(), None);
        }
        std::process::exit(1)
    }
}
