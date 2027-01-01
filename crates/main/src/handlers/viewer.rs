use crate::handlers::{language, window as app_window};
use crate::{MainWindow, ModelViewer, ModelViewerWindow, OutfitPart, OutfitToggle, Strings};
use anyhow::{Context, Result, anyhow};
use backend::retoc::AesKeys;
use engine::Engine;
use log::{error, info};
use model_viewer::{Game, GlPreview, OrbitCamera, Outfit, Outfits, PreviewModel, Vfs, glow};
use slint::{
    BorrowedOpenGLTextureBuilder, BorrowedOpenGLTextureOrigin, CloseRequestResponse,
    ComponentHandle, GraphicsAPI, Image, LogicalSize, Model, ModelRc, RenderingState, SharedString,
    VecModel,
};

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

const NO_WINDOW: u64 = 0;
const WINDOW_SIZE: f32 = 600.0;

static VFS: Mutex<Option<(Game, Vfs)>> = Mutex::new(None);
static OPEN_WINDOW: AtomicU64 = AtomicU64::new(NO_WINDOW);
static NEXT_WINDOW: AtomicU64 = AtomicU64::new(NO_WINDOW + 1);

thread_local! {
    static CURRENT: RefCell<Option<Viewer>> = const { RefCell::new(None) };
    static GENERATION: Cell<u64> = const { Cell::new(0) };
}

struct Viewer {
    id: u64,
    window: ModelViewerWindow,
    view: Rc<RefCell<View>>,
    dir: PathBuf,
    outfits: Vec<Outfit>,
    parts: Vec<usize>,
}

enum Request {
    Mod,
    Pak(String),
    Outfit(String, Box<Outfit>),
}

struct Loaded {
    paks: Option<Vec<String>>,
    outfits: Option<Outfits>,
    model: Result<PreviewModel>,
}

#[derive(Default)]
struct View {
    pending: Option<PreviewModel>,
    camera: OrbitCamera,
    dirty: bool,
    hidden: bool,
}

pub fn register(main_window: &MainWindow) {
    let weak = main_window.as_weak();
    main_window.global::<ModelViewer>().on_open(move || {
        if let Some(dir) = rfd::FileDialog::new().pick_folder()
            && let Some(w) = weak.upgrade()
        {
            open(&w, dir);
        }
    });
}

pub fn open(main_window: &MainWindow, dir: PathBuf) {
    let window = match ModelViewerWindow::new() {
        Ok(w) => w,
        Err(e) => {
            error!("failed to create the model viewer window: {e}");
            return;
        }
    };
    language::apply(&window);
    window.set_status(window.global::<Strings>().get_viewer_loading());

    let view = Rc::new(RefCell::new(View::default()));
    let weak = window.as_weak();
    let rotate_view = view.clone();
    let zoom_view = view.clone();
    let zoom_weak = window.as_weak();
    let pan_view = view.clone();
    let pan_weak = window.as_weak();
    window.on_rotate(move |dx, dy| {
        let mut v = rotate_view.borrow_mut();
        v.camera.rotate(dx, dy);
        v.dirty = true;
        if let Some(w) = weak.upgrade() {
            w.window().request_redraw();
        }
    });

    window.on_zoom(move |delta| {
        let mut v = zoom_view.borrow_mut();
        v.camera.zoom(delta);
        v.dirty = true;
        if let Some(w) = zoom_weak.upgrade() {
            w.window().request_redraw();
        }
    });

    window.on_pan(move |dx, dy| {
        let mut v = pan_view.borrow_mut();
        v.camera.pan(dx, dy);
        v.dirty = true;
        if let Some(w) = pan_weak.upgrade() {
            w.window().request_redraw();
        }
    });

    window.on_select_pak(select_pak);
    window.on_select_outfit(select_outfit);
    window.on_select_part(select_part);
    window.on_select_toggle(select_toggle);

    let window_id = NEXT_WINDOW.fetch_add(1, Ordering::SeqCst);
    window.window().on_close_requested(move || {
        release(window_id);
        CloseRequestResponse::HideWindow
    });

    if let Err(e) = attach_renderer(&window, view.clone()) {
        window.set_status(format!("{e}").into());
    }
    app_window::center_over(
        window.window(),
        main_window.window(),
        LogicalSize::new(WINDOW_SIZE, WINDOW_SIZE),
    );
    if let Err(e) = window.show() {
        error!("failed to show the model viewer window: {e}");
        return;
    }

    OPEN_WINDOW.store(window_id, Ordering::SeqCst);
    CURRENT.with_borrow_mut(|current| {
        *current = Some(Viewer {
            id: window_id,
            window,
            view,
            dir: dir.clone(),
            outfits: Vec::new(),
            parts: Vec::new(),
        })
    });
    start_load(dir, Request::Mod);
}

fn release(window_id: u64) {
    let _ = slint::invoke_from_event_loop(move || {
        let closed =
            CURRENT.with_borrow_mut(|current| current.take_if(|viewer| viewer.id == window_id));
        drop(closed);
    });

    let was_open = OPEN_WINDOW
        .compare_exchange(window_id, NO_WINDOW, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok();
    if was_open {
        std::thread::spawn(|| {
            if let Ok(mut guard) = VFS.lock() {
                release_if_closed(&mut guard);
            }
        });
    }
}

fn release_if_closed(mounted: &mut Option<(Game, Vfs)>) {
    if OPEN_WINDOW.load(Ordering::SeqCst) == NO_WINDOW {
        *mounted = None;
    }
}

fn select_pak(index: i32) {
    let request = CURRENT.with_borrow_mut(|current| {
        let viewer = current.as_mut()?;
        let window = &viewer.window;
        let pak = window.get_paks().row_data(usize::try_from(index).ok()?)?;
        window.set_pak_index(index);
        window.set_outfits(ModelRc::default());
        window.set_parts(ModelRc::default());
        window.set_toggles(ModelRc::default());
        viewer.outfits.clear();
        viewer.parts.clear();
        show_loading(viewer);
        Some((viewer.dir.clone(), Request::Pak(pak.to_string())))
    });
    if let Some((dir, request)) = request {
        start_load(dir, request);
    }
}

fn select_outfit(index: i32) {
    let request = CURRENT.with_borrow(|current| {
        let viewer = current.as_ref()?;
        let window = &viewer.window;
        let outfit = viewer.outfits.get(usize::try_from(index).ok()?)?.clone();
        let pak = window
            .get_paks()
            .row_data(usize::try_from(window.get_pak_index()).ok()?)?;
        window.set_outfit_index(index);
        show_parts(viewer);
        show_loading(viewer);
        Some((
            viewer.dir.clone(),
            Request::Outfit(pak.to_string(), Box::new(outfit)),
        ))
    });
    if let Some((dir, request)) = request {
        start_load(dir, request);
    }
}

fn part_stride(parts: &[usize], part: usize) -> usize {
    parts.iter().skip(part + 1).product()
}

fn select_part(part: i32, option: i32) {
    let index = CURRENT.with_borrow(|current| {
        let viewer = current.as_ref()?;
        let (part, option) = (usize::try_from(part).ok()?, usize::try_from(option).ok()?);
        let index = usize::try_from(viewer.window.get_outfit_index()).ok()?;
        let stride = part_stride(&viewer.parts, part);
        let selected = index / stride % viewer.parts.get(part)?;
        i32::try_from(index - selected * stride + option * stride).ok()
    });
    if let Some(index) = index {
        select_outfit(index);
    }
}

fn select_toggle(toggle: i32, option: i32) {
    let index = CURRENT.with_borrow_mut(|current| {
        let viewer = current.as_mut()?;
        let index = viewer.window.get_outfit_index();
        let outfit = viewer.outfits.get_mut(usize::try_from(index).ok()?)?;
        outfit.choose(usize::try_from(toggle).ok()?, usize::try_from(option).ok()?);

        Some(index)
    });
    if let Some(index) = index {
        select_outfit(index);
    }
}

fn show_parts(viewer: &Viewer) {
    let index = usize::try_from(viewer.window.get_outfit_index()).unwrap_or_default();
    let parts: Vec<OutfitPart> = viewer
        .parts
        .iter()
        .enumerate()
        .map(|(part, &count)| OutfitPart {
            index: (index / part_stride(&viewer.parts, part) % count) as i32,
            count: count as i32,
        })
        .collect();
    viewer.window.set_parts(ModelRc::new(VecModel::from(parts)));

    let toggles: Vec<OutfitToggle> = viewer
        .outfits
        .get(index)
        .map(Outfit::switches)
        .unwrap_or_default()
        .into_iter()
        .map(|s| OutfitToggle {
            id: s.toggle as i32,
            name: s.name.into(),
            count: s.count as i32,
            index: s.index as i32,
        })
        .collect();
    viewer
        .window
        .set_toggles(ModelRc::new(VecModel::from(toggles)));
}

fn show_loading(viewer: &Viewer) {
    let window = &viewer.window;
    viewer.view.borrow_mut().hidden = true;
    window.set_busy(true);
    window.set_frame(Image::default());
    window.set_status(window.global::<Strings>().get_viewer_loading());
}

fn start_load(dir: PathBuf, request: Request) {
    let generation = GENERATION.with(|g| {
        g.set(g.get() + 1);
        g.get()
    });
    std::thread::spawn(move || {
        let result = load(&dir, request);
        let _ = slint::invoke_from_event_loop(move || deliver(generation, result));
    });
}

fn mount(engine: &dyn Engine, viewer: &dyn engine::ModelViewer, game: Game) -> Result<Vfs> {
    let content_path = viewer
        .content_path()
        .context("Model Viewer could not get the Content path.")?;
    let bin_dir = std::env::current_dir()
        .context("Couldn't get current directory.")?
        .join(engine.bin_dir());
    let key_list = bin_dir.join("keys.json");
    let key_path = if key_list.is_file() {
        key_list
    } else {
        bin_dir.join("aes.key")
    };
    let keys = std::fs::read_to_string(&key_path)
        .with_context(|| format!("failed to read the AES key {}", key_path.display()))?;
    let keys = AesKeys::parse(&keys)?;
    info!("mounting game files from {}", content_path.display());
    Vfs::mount(
        game,
        &content_path,
        Some(&keys),
        Some(&bin_dir.join("mappings.usmap")),
    )
}

fn load(dir: &Path, request: Request) -> Result<Loaded> {
    let mut guard = VFS
        .lock()
        .map_err(|_| anyhow::anyhow!("the game files lock is poisoned"))?;
    let result = load_mounted(&mut guard, dir, request);
    release_if_closed(&mut guard);
    result
}

fn load_mounted(mounted: &mut Option<(Game, Vfs)>, dir: &Path, request: Request) -> Result<Loaded> {
    let engine = engine::active().context("no game is selected")?;
    let (Some(viewer), Some(game)) = (engine.model_viewer(), Game::from_id(engine.id())) else {
        return Err(anyhow!(
            "The current Engine does not implement the Model Viewer."
        ));
    };
    if mounted.as_ref().is_none_or(|(current, _)| *current != game) {
        *mounted = None;
        *mounted = Some((game, mount(engine, viewer, game)?));
    }

    let (_, vfs) = mounted.as_mut().context("game files are not mounted")?;
    let (paks, pak, outfit) = match request {
        Request::Mod => {
            let paks = vfs.mod_paks(dir)?;
            let first = paks.first().context("the mod has no paks")?.clone();
            (Some(paks), first, None)
        }
        Request::Pak(pak) => (None, pak, None),
        Request::Outfit(pak, outfit) => (None, pak, Some(outfit)),
    };
    let (outfits, model) = match outfit {
        Some(outfit) => (None, vfs.load_outfit(dir, &pak, &outfit)),
        None => match vfs.pak_outfits(dir, &pak) {
            Ok(outfits) => {
                let model = match outfits.list.get(outfits.default) {
                    Some(outfit) => vfs.load_outfit(dir, &pak, outfit),
                    None => Err(anyhow!("the pak has no outfits")),
                };
                (Some(outfits), model)
            }
            Err(e) => (None, Err(e)),
        },
    };
    if let Ok(model) = &model {
        info!(
            "model viewer loaded {} from {pak} ({} vertices, {} textures)",
            model.name,
            model.vertices.len(),
            model.textures.len()
        );
    }
    Ok(Loaded {
        paks,
        outfits,
        model,
    })
}

fn deliver(generation: u64, result: Result<Loaded>) {
    if GENERATION.get() != generation {
        return;
    }
    CURRENT.with_borrow_mut(|current| {
        let Some(viewer) = current else { return };
        let model = result.and_then(|loaded| {
            if let Some(paks) = loaded.paks {
                let names: Vec<SharedString> = paks.into_iter().map(SharedString::from).collect();
                viewer.window.set_paks(ModelRc::new(VecModel::from(names)));
            }
            if let Some(outfits) = loaded.outfits {
                let window = &viewer.window;
                let default_name = window.global::<Strings>().get_viewer_default_outfit();
                let names: Vec<SharedString> = outfits
                    .list
                    .iter()
                    .map(|o| o.name.as_deref().map_or(default_name.clone(), Into::into))
                    .collect();
                window.set_outfits(ModelRc::new(VecModel::from(names)));
                window.set_outfit_index(i32::try_from(outfits.default).unwrap_or_default());
                viewer.outfits = outfits.list;
                viewer.parts = outfits.parts;
                show_parts(viewer);
            }
            loaded.model
        });
        viewer.window.set_busy(false);
        match model {
            Ok(model) => {
                let mut v = viewer.view.borrow_mut();
                v.pending = Some(model);
                v.dirty = true;
                v.hidden = false;
                viewer.window.set_status("".into());
            }
            Err(e) => {
                error!("model viewer: {e:#}");
                viewer.window.set_status(format!("{e:#}").into());
            }
        }
        viewer.window.window().request_redraw();
    });
}

fn attach_renderer(
    window: &ModelViewerWindow,
    view: Rc<RefCell<View>>,
) -> Result<(), slint::SetRenderingNotifierError> {
    let weak = window.as_weak();
    let mut gl: Option<(glow::Context, GlPreview)> = None;
    let mut last_size = (0, 0);
    window
        .window()
        .set_rendering_notifier(move |state, api| match state {
            RenderingState::RenderingSetup => {
                let GraphicsAPI::NativeOpenGL { get_proc_address } = api else {
                    return;
                };
                let context = unsafe {
                    glow::Context::from_loader_function_cstr(|name| get_proc_address(name))
                };
                match GlPreview::new(&context) {
                    Ok(preview) => {
                        gl = Some((context, preview));
                        view.borrow_mut().dirty = true;
                    }
                    Err(e) => error!("model viewer: {e:#}"),
                }
            }
            RenderingState::BeforeRendering => {
                let (Some((context, preview)), Some(w)) = (gl.as_mut(), weak.upgrade()) else {
                    return;
                };
                let mut v = view.borrow_mut();
                if let Some(model) = v.pending.take()
                    && let Err(e) = preview.upload(context, &model)
                {
                    error!("model viewer: {e:#}");
                    w.set_status(format!("{e:#}").into());
                    return;
                }
                let size = w.window().size();
                let size = (size.width, size.height);
                if v.hidden || !preview.has_model() || (!v.dirty && size == last_size) {
                    return;
                }
                v.dirty = false;
                last_size = size;
                match preview.render(context, size.0, size.1, &v.camera) {
                    Ok(texture) => {
                        let image = unsafe {
                            BorrowedOpenGLTextureBuilder::new_gl_2d_rgba_texture(
                                texture,
                                [size.0, size.1].into(),
                            )
                            .origin(BorrowedOpenGLTextureOrigin::BottomLeft)
                            .build()
                        };
                        w.set_frame(image);
                    }
                    Err(e) => error!("model viewer: {e:#}"),
                }
            }
            RenderingState::RenderingTeardown => {
                if let Some((context, preview)) = gl.take() {
                    preview.destroy(&context);
                }
            }
            _ => {}
        })
}
