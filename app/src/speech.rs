//! Speech through the running screen reader, with prism.
//!
//! live-region raises UIA notifications from a control of our window, and screen readers read
//! those only while the window is in front, so a system-wide shortcut pressed in another
//! program was answered with silence. prism talks to NVDA, JAWS, Narrator, VoiceOver and the
//! rest directly, whichever window has the focus, and sends to braille as well.
//!
//! Only screen readers are used, never a plain voice (SAPI, OneCore, AVSpeech): with no screen
//! reader running, a voice of our own would talk over Narrator or the music. Without one, the
//! caller falls back to live-region.
//!
//! Everything here runs on the GUI thread; only prism's availability hook doesn't, and it just
//! raises a flag.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

use prismer::{Backend, Features, Prism};

/// Set when a backend starts or stops (a screen reader started or quit), so the next thing said
/// picks the backend again.
static RESELECT: AtomicBool = AtomicBool::new(true);

struct Speech {
    prism: &'static Prism,
    backend: Option<Backend<'static>>,
}

thread_local! {
    static SPEECH: RefCell<Option<Speech>> = const { RefCell::new(None) };
}

/// Starts prism. Call once, on the GUI thread, after the main window exists: Narrator's
/// backend needs a window of ours to speak from.
pub fn init() {
    let prism = Prism::builder()
        .on_availability(|_, name, available| {
            tracing::debug!("speech: {name} {}", if available { "available" } else { "gone" });
            RESELECT.store(true, Ordering::Relaxed);
        })
        .build();
    match prism {
        // Lives as long as the process: backends borrow it.
        Ok(prism) => SPEECH.with_borrow_mut(|s| *s = Some(Speech { prism: Box::leak(Box::new(prism)), backend: None })),
        Err(e) => tracing::warn!("speech: prism didn't start: {e}"),
    }
}

/// Has the running screen reader say `text`, in speech and braille, cutting off what it was
/// saying when `interrupt` is set. Returns false when no screen reader took it.
pub fn output(text: &str, interrupt: bool) -> bool {
    SPEECH.with_borrow_mut(|speech| {
        let Some(speech) = speech else { return false };
        if RESELECT.swap(false, Ordering::Relaxed) {
            speech.backend = None;
            speech.backend = select(speech.prism);
        }
        if let Some(backend) = &speech.backend {
            if backend.output(text, interrupt).is_ok() {
                return true;
            }
            // Quit since it was picked, before the availability poll noticed: pick again.
            tracing::debug!("speech: {} failed, picking again", backend.name());
            speech.backend = None;
            speech.backend = select(speech.prism);
            if let Some(backend) = &speech.backend {
                return backend.output(text, interrupt).is_ok();
            }
        }
        false
    })
}

/// The screen reader with the highest priority that is running, if any.
fn select(prism: &'static Prism) -> Option<Backend<'static>> {
    let mut ids = prism.backend_ids();
    ids.sort_by_key(|id| std::cmp::Reverse(prism.backend_priority(*id)));
    let picked = ids.into_iter().find_map(|id| {
        let backend = prism.create(id).ok()?;
        (backend.supports(Features::IS_SCREEN_READER) && backend.initialize().is_ok()).then_some(backend)
    });
    match &picked {
        Some(backend) => tracing::info!("speech: through {}", backend.name()),
        None => tracing::info!("speech: no screen reader running"),
    }
    picked
}
