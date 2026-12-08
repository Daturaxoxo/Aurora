use crate::handlers::language;
use crate::{MainWindow, ModelViewer, ModelViewerWindow, Strings};
use anyhow::{Context, Result, anyhow};
use log::{error, info};
use model_viewer::{GlPreview, OrbitCamera, PreviewModel, Vfs, glow};
use slint::{
    BorrowedOpenGLTextureBuilder, BorrowedOpenGLTextureOrigin, ComponentHandle, GraphicsAPI,
    RenderingState,
};

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Mutex;

static VFS: Mutex<Option<Vfs>> = Mutex::new(None);

thread_local! {
    static CURRENT: RefCell<Option<Viewer>> = const { RefCell::new(None) };
    static GENERATION: Cell<u64> = const { Cell::new(0) };
}

struct Viewer {
    window: ModelViewerWindow,
    view: Rc<RefCell<View>>,
}

#[derive(Default)]
struct View {
    pending: Option<PreviewModel>,
    camera: OrbitCamera,
    dirty: bool,
}

pub fn register(main_window: &MainWindow) {
    main_window.global::<ModelViewer>().on_open(open);
}

fn open() {
    let Some(dir) = rfd::FileDialog::new().pick_folder() else {
        return;
    };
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

    if let Err(e) = attach_renderer(&window, view.clone()) {
        window.set_status(format!("{e}").into());
    }
    if let Err(e) = window.show() {
        error!("failed to show the model viewer window: {e}");
        return;
    }

    let generation = GENERATION.with(|g| {
        g.set(g.get() + 1);
        g.get()
    });
    CURRENT.with_borrow_mut(|current| *current = Some(Viewer { window, view }));
    std::thread::spawn(move || {
        let result = load(&dir);
        let _ = slint::invoke_from_event_loop(move || deliver(generation, result));
    });
}

fn load(dir: &Path) -> Result<PreviewModel> {
    let mut guard = VFS
        .lock()
        .map_err(|_| anyhow::anyhow!("the game files lock is poisoned"))?;

    if guard.is_none() {
        let Ok(current_dir) = std::env::current_dir() else {
            return Err(anyhow!("Couldn't get current directory."));
        };

        if let Some(engine) = engine::active() {
            if engine.model_viewer().is_none() {
                return Err(anyhow!(
                    "The current Engine does not implement the Model Viewer."
                ));
            }

            let Some(content_path) = &engine.model_viewer().unwrap().content_path() else {
                return Err(anyhow!("Model Viewer could not get the Content path."));
            };
            let bin_aes = engine.bin_dir().join("aes.key");
            let bin_usmap = engine.bin_dir().join("mappings.usmap");

            let key = std::fs::read_to_string(&current_dir.join(bin_aes))
                .context("failed to read the AES key")?;
            info!("mounting game files from {}", content_path.display());

            *guard = Some(Vfs::mount(
                Path::new(content_path),
                Some(key.trim()),
                Some(Path::new(&current_dir.join(bin_usmap))),
            )?);
        }
    }

    let vfs = guard.as_mut().context("game files are not mounted")?;
    let overlay = vfs.add_overlay(&PathBuf::from(dir), None)?;
    let model = vfs.load_preview(overlay);
    vfs.remove_overlay(overlay)?;
    let model = model?;
    info!(
        "model viewer loaded {} ({} vertices, {} textures)",
        model.name,
        model.vertices.len(),
        model.textures.len()
    );
    Ok(model)
}

fn deliver(generation: u64, result: anyhow::Result<PreviewModel>) {
    if GENERATION.get() != generation {
        return;
    }
    CURRENT.with_borrow(|current| {
        let Some(viewer) = current else { return };
        match result {
            Ok(model) => {
                let mut v = viewer.view.borrow_mut();
                v.pending = Some(model);
                v.dirty = true;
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
                if !preview.has_model() || (!v.dirty && size == last_size) {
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
