//! `visual`: screenshots through `screencap` and the framework helper, the UI tree through the
//! module's hierarchy child, input through `input`. A coordinate input is checked against a fresh
//! tree first, so it never lands on a screen other than the one the caller observed.

use super::{Tools, artifacts};
use crate::HelperFamily;
use crate::error::ErrorCode;
use crate::error::ToolError;
use crate::platform::subprocess::{run, spawn};
use crate::platform::visual_types::{DisplayGeometry, NodeBounds, VisualNode};
use crate::tools::screen::ScreenQueue;
use crate::tools::visual_types::{VisualInteractInput, VisualObserveInput, VisualSource, VisualViewInput};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const TTL_MS: u64 = 300_000;
const OBSERVATION_LIMIT: usize = 32;
const MAX_NODES: u32 = 5_000;
const MAX_IMAGE_BYTES: u64 = 8 << 20;
const MAX_TEXT_BYTES: usize = 65_536;
const MAX_NODE_TEXT_BYTES: usize = 4_096;
/// An observation whose nodes hold fewer readable texts than this comes with a screenshot unless
/// the caller chose.
const AUTO_IMAGE_BELOW: usize = 3;
/// Time for the screen to answer an input before it is observed again.
const INPUT_SETTLE: Duration = Duration::from_millis(300);
const INPUT_TIMEOUT: Duration = Duration::from_secs(5);
/// `KEYCODE_PASTE`: the focused editor inserts the primary clip.
const KEYCODE_PASTE: &str = "279";

/// What an observation saw, kept so later input can aim at it.
#[derive(Clone)]
struct Observation {
    created_ms: u64,
    display: DisplayGeometry,
    /// The SHA-256 of the UI tree, when it was read.
    scene: Option<String>,
    package: Option<String>,
    /// The nodes shown to the caller and how many it asked for.
    nodes: Option<(u32, Vec<VisualNode>)>,
}

#[derive(Default)]
pub(crate) struct Screen {
    observations: Mutex<BTreeMap<String, Observation>>,
    last_input: Mutex<Option<Instant>>,
    /// One paste at a time: two pastes sharing the clipboard would paste each other's text.
    paste: Mutex<()>,
    pub(crate) input: ScreenQueue,
}

/// The UI tree as `uiautomator dump` writes it.
struct Tree {
    package: Option<String>,
    nodes: Vec<VisualNode>,
    truncated: bool,
    sha256: String,
}

pub(super) fn observe(tools: &Tools, input: &VisualObserveInput) -> Result<Value, ToolError> {
    if input.include_nodes && !(1..=MAX_NODES).contains(&input.max_nodes) {
        return Err(ToolError::invalid("visual max_nodes is out of bounds"));
    }
    let since_input = lock(&tools.screen.last_input).map(|at| at.elapsed());
    if let Some(remaining) = since_input.and_then(|since| INPUT_SETTLE.checked_sub(since)) {
        std::thread::sleep(remaining);
    }
    let created_ms = now_ms();
    let display = display(tools)?;
    let observation_id = uuid::Uuid::new_v4().hyphenated().to_string();
    let mut result = json!({
        "observation_id": observation_id,
        "observed_at": instant(created_ms),
        "display": display,
    });
    // Every coordinate is bound to a scene, so the tree is read even when no node is shown.
    let mut observation = Observation { created_ms, display: display.clone(), scene: None, package: None, nodes: None };
    let mut readable = 0;
    match tree(tools, if input.include_nodes { input.max_nodes } else { 1 }) {
        Ok(tree) => {
            observation.scene = Some(tree.sha256);
            observation.package = tree.package.clone();
            if input.include_nodes {
                if let Some(package) = &tree.package {
                    result["foreground"] = json!({"package": package});
                }
                let (width, height) = (i64::from(display.width), i64::from(display.height));
                // What the model is shown of the nodes: text or a description, on the display.
                readable = tree
                    .nodes
                    .iter()
                    .filter(|node| {
                        [&node.text, &node.content_description].into_iter().flatten().any(|text| !text.is_empty())
                            && node.bounds.on_display(width, height)
                    })
                    .count();
                result["nodes"] = json!(tree.nodes);
                result["nodes_truncated"] = json!(tree.truncated);
                observation.nodes = Some((input.max_nodes, tree.nodes));
            }
        }
        Err(error) if input.include_nodes => result["nodes_unavailable_reason"] = json!(error.code),
        Err(_) => {}
    }
    // Text and controls are read from the nodes; a screen they say little about is shown.
    if input.include_image.unwrap_or(readable < AUTO_IMAGE_BELOW) {
        match capture(tools, &display) {
            Ok(image_ref) => {
                result["image_ref"] = json!(image_ref);
                result["image_format"] = json!("jpeg");
                if is_foreground_secure() {
                    result["secure_window"] = json!(true);
                }
            }
            Err(error) => result["image_unavailable_reason"] = json!(error.code),
        }
    }
    result["interact"] = json!({"coordinate": observation.scene.is_some(), "ttl_ms": TTL_MS});
    let mut observations = lock(&tools.screen.observations);
    observations.retain(|_, kept| created_ms.saturating_sub(kept.created_ms) < TTL_MS);
    while observations.len() >= OBSERVATION_LIMIT {
        let Some(oldest) = observations.iter().min_by_key(|(_, kept)| kept.created_ms).map(|(id, _)| id.clone()) else {
            break;
        };
        observations.remove(&oldest);
    }
    observations.insert(observation_id, observation);
    Ok(result)
}

pub(super) fn view(tools: &Tools, input: &VisualViewInput) -> Result<Value, ToolError> {
    if input.region.as_ref().is_some_and(|region| region.width == 0 || region.height == 0) {
        return Err(ToolError::invalid("visual region dimensions must be positive"));
    }
    let opened = |error| ToolError::os(ErrorCode::IoError, "visual file operation failed", &error);
    let source = match &input.source {
        VisualSource::ImageRef { image_ref } => {
            let path = artifacts::find(&tools.base, image_ref)?;
            if !matches!(path.extension().and_then(|extension| extension.to_str()), Some("jpg" | "png" | "heic")) {
                return Err(ToolError::invalid("visual image_ref is not an image artifact"));
            }
            File::open(path).map_err(opened)?
        }
        VisualSource::Path { path } => {
            OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(path).map_err(opened)?
        }
        VisualSource::ContentUri { content_uri } => crate::platform::content::open(content_uri, &tools.base)?,
    };
    // The helper runs as root, so it reads the open source through this process's descriptor.
    let path = PathBuf::from(format!("/proc/{}/fd/{}", std::process::id(), source.as_raw_fd()));
    let (bytes, width, height) = encode(tools, &path, input.region.as_ref())?;
    let image_ref = artifacts::publish(&tools.base, "image", "jpg", &bytes)?;
    Ok(json!({"image_ref": image_ref, "width": width, "height": height, "format": "jpeg"}))
}

pub(super) fn interact(tools: &Tools, input: &VisualInteractInput) -> Result<Value, ToolError> {
    let _input = tools.screen.input.admit(input.lease_id())?;
    let focused = |operation: &str| json!({"delivered": true, "operation": operation, "target": "focused", "execution_class": "magisk"});
    let result = match input {
        VisualInteractInput::Tap { observation_id, node, x, y, .. } => {
            let (x, y) = target(tools, observation_id.as_str(), *node, *x, *y)?;
            aim(tools, observation_id.as_str(), "tap", (x, y), None)?;
            run_input(&["tap", &x.to_string(), &y.to_string()])?;
            coordinate("tap")
        }
        VisualInteractInput::LongPress { observation_id, node, x, y, .. } => {
            let (x, y) = target(tools, observation_id.as_str(), *node, *x, *y)?;
            aim(tools, observation_id.as_str(), "long_press", (x, y), None)?;
            let (x, y) = (x.to_string(), y.to_string());
            run_input(&["swipe", &x, &y, &x, &y, "500"])?;
            coordinate("long_press")
        }
        VisualInteractInput::Swipe { observation_id, from_x, from_y, to_x, to_y, duration_ms, .. } => {
            if !(1..=10_000).contains(duration_ms) {
                return Err(ToolError::invalid("visual swipe duration is out of bounds"));
            }
            aim(tools, observation_id.as_str(), "swipe", (*from_x, *from_y), Some((*to_x, *to_y)))?;
            let arguments = [from_x, from_y, to_x, to_y].map(u32::to_string);
            let duration = duration_ms.to_string();
            run(
                "/system/bin/input",
                &["swipe", &arguments[0], &arguments[1], &arguments[2], &arguments[3], &duration],
                Duration::from_millis(duration_ms.saturating_add(5_000).min(15_000)),
                1 << 20,
            )?;
            coordinate("swipe")
        }
        VisualInteractInput::Text { text, observation_id, .. } => {
            if text.len() > MAX_TEXT_BYTES {
                return Err(ToolError::invalid("visual text is out of bounds"));
            }
            hold_window(tools, observation_id.as_ref().map(|id| id.as_str()))?;
            if text.contains('\0') {
                return Err(ToolError::new(ErrorCode::Unsupported, "root focused text cannot contain NUL bytes"));
            }
            // `input text` maps characters through the virtual keyboard, which covers printable
            // ASCII only, and turns `%s` into a space; longer or non-ASCII text goes via paste.
            if text.len() <= 8_192 && text.bytes().all(|byte| (0x20..=0x7e).contains(&byte)) && !text.contains("%s") {
                run_input(&["text", text])?;
            } else {
                paste(tools, text)?;
            }
            focused("text")
        }
        VisualInteractInput::Key { key_code, meta_state, observation_id, .. } => {
            hold_window(tools, observation_id.as_ref().map(|id| id.as_str()))?;
            let modifiers = modifier_keys(*meta_state).filter(|_| *key_code >= 0).ok_or_else(|| {
                ToolError::new(ErrorCode::Unsupported, "root key input cannot represent the requested meta state")
            })?;
            let key = key_code.to_string();
            if modifiers.is_empty() {
                run_input(&["keyevent", &key])?;
            } else {
                let keys = modifiers.iter().map(i32::to_string).chain([key]).collect::<Vec<_>>();
                let mut arguments = vec!["keycombination"];
                arguments.extend(keys.iter().map(String::as_str));
                run_input(&arguments)?;
            }
            focused("key")
        }
    };
    *lock(&tools.screen.last_input) = Some(Instant::now());
    Ok(result)
}

pub(super) fn return_to_chat(tools: &Tools) -> Result<Value, ToolError> {
    let package_name = crate::build_identity().frontend_package;
    if tree(tools, 1).ok().and_then(|current| current.package).as_deref() == Some(package_name) {
        return Ok(json!({
            "returned": true,
            "already_foreground": true,
            "package_name": package_name,
        }));
    }
    let response = tools
        .helper
        .request(HelperFamily::Launch, json!({"operation": "launch_package", "package_name": package_name}))?;
    if response != json!({"completed": true}) {
        return Err(ToolError::new(ErrorCode::IoError, "framework helper response is invalid"));
    }
    Ok(json!({
        "returned": true,
        "already_foreground": false,
        "package_name": package_name,
    }))
}

fn coordinate(operation: &str) -> Value {
    json!({"delivered": true, "operation": operation, "target": "coordinate", "execution_class": "magisk"})
}

fn run_input(arguments: &[&str]) -> Result<(), ToolError> {
    run("/system/bin/input", arguments, INPUT_TIMEOUT, 1 << 20).map(|_| ())
}

/// The live observation `id` names.
fn observation(tools: &Tools, id: &str) -> Result<Observation, ToolError> {
    let mut observations = lock(&tools.screen.observations);
    match observations.get(id) {
        Some(found) if now_ms().saturating_sub(found.created_ms) < TTL_MS => Ok(found.clone()),
        _ => {
            observations.remove(id);
            Err(stale("visual reference expired"))
        }
    }
}

/// The point an input aims at: the center of the visible part of node `node` in observation `id`,
/// or the coordinates given.
fn target(tools: &Tools, id: &str, node: Option<u32>, x: Option<u32>, y: Option<u32>) -> Result<(u32, u32), ToolError> {
    match (node, x, y) {
        (None, Some(x), Some(y)) => Ok((x, y)),
        (Some(index), None, None) => {
            let observed = observation(tools, id)?;
            let (_, nodes) = observed
                .nodes
                .as_ref()
                .ok_or_else(|| ToolError::invalid("this observation has no nodes; give x and y"))?;
            let bounds = &nodes
                .get(index as usize)
                .ok_or_else(|| ToolError::invalid("visual node is not in the observation"))?
                .bounds;
            let clamp = |low: i32, high: i32, limit: u32| {
                let (low, high) = (low.max(0), high.min(i32::try_from(limit).unwrap_or(i32::MAX)));
                (low < high).then(|| u32::try_from(low + (high - low) / 2).unwrap_or(0))
            };
            match (
                clamp(bounds.left, bounds.right, observed.display.width),
                clamp(bounds.top, bounds.bottom, observed.display.height),
            ) {
                (Some(x), Some(y)) => Ok((x, y)),
                _ => Err(ToolError::invalid("visual node has no visible area")),
            }
        }
        _ => Err(ToolError::invalid("give node, or x and y")),
    }
}

/// Checks that a coordinate input from observation `id` still meets what the caller saw. Every
/// observation holds the display geometry and foreground package; an observation with nodes also
/// holds the structural control under the target point (ignoring volatile text such as rotating
/// search hints or timers) for non-swipe actions.
fn aim(tools: &Tools, id: &str, operation: &str, from: (u32, u32), to: Option<(u32, u32)>) -> Result<(), ToolError> {
    let observed = observation(tools, id)?;
    if observed.scene.is_none() {
        return Err(stale("visual reference expired"));
    }
    for (x, y) in std::iter::once(from).chain(to) {
        if x >= observed.display.width || y >= observed.display.height {
            return Err(ToolError::invalid("visual coordinate lies outside the observation"));
        }
    }
    if display(tools)? != observed.display {
        return Err(stale("visual display changed"));
    }
    let fresh = tree(tools, observed.nodes.as_ref().map_or(1, |(max, _)| *max))?;
    if fresh.package != observed.package {
        return Err(stale("visual window changed"));
    }
    if let Some((_, nodes)) = &observed.nodes
        && operation != "swipe"
        && node_at(&fresh.nodes, from) != node_at(nodes, from)
    {
        return Err(stale("visual target changed"));
    }
    Ok(())
}

/// Structural identity of the last node, in the tree's own order, whose bounds hold the point.
/// Excludes `text` and `content_description` so rotating placeholders or clocks do not invalidate
/// an otherwise unchanged target control.
fn node_at(nodes: &[VisualNode], (x, y): (u32, u32)) -> Option<Value> {
    let (x, y) = (i64::from(x), i64::from(y));
    nodes
        .iter()
        .rev()
        .find(|node| {
            let NodeBounds { left, top, right, bottom } = node.bounds;
            i64::from(left) <= x && x < i64::from(right) && i64::from(top) <= y && y < i64::from(bottom)
        })
        .map(|node| {
            json!([node.resource_id, node.class_name, node.package_name, node.bounds, node.clickable, node.enabled,])
        })
}

/// Checks that the app in front is still the one observation `id` saw; text and keys name no node.
fn hold_window(tools: &Tools, id: Option<&str>) -> Result<(), ToolError> {
    let Some(id) = id else {
        return Ok(());
    };
    let expected = observation(tools, id)?.package.ok_or_else(|| stale("visual observation has no foreground app"))?;
    if tree(tools, 1)?.package.as_deref() != Some(&expected) {
        return Err(stale("visual window changed"));
    }
    Ok(())
}

/// Delivers text `input text` cannot type by pasting it: the previous text clip is saved, the text
/// is written marked sensitive so keyboards keep it out of previews and history, `KEYCODE_PASTE`
/// is sent, and the previous clip is put back (or the clipboard cleared when it held no text).
fn paste(tools: &Tools, text: &str) -> Result<(), ToolError> {
    let _one = lock(&tools.screen.paste);
    let helper = &tools.helper;
    let previous =
        helper.clipboard("read", &json!({}))?["text"].as_str().filter(|text| !text.is_empty()).map(str::to_owned);
    helper.clipboard("write", &json!({"text": text, "sensitive": true}))?;
    let pasted = run_input(&["keyevent", KEYCODE_PASTE]);
    let restored = match previous {
        Some(previous) => helper.clipboard("write", &json!({"text": previous})),
        None => helper.clipboard("clear", &json!({})),
    };
    match (pasted, restored) {
        (Err(error), _) => Err(error),
        (Ok(()), Ok(_)) => Ok(()),
        // The text reached the editor; the caller must not retry it, but must learn the
        // clipboard still holds it.
        (Ok(()), Err(_)) => Err(ToolError::new(
            ErrorCode::ExecutionFailed,
            "text was pasted but the previous clipboard could not be restored",
        )),
    }
}

/// The modifier keycodes `input keycombination` holds for an Android `meta_state`, in press order.
/// A state with bits no modifier key represents (caps/num/scroll lock, sym, function) has none.
fn modifier_keys(meta_state: i32) -> Option<Vec<i32>> {
    // (generic, left, right, left keycode, right keycode) for shift, alt, ctrl and meta.
    const FAMILIES: [(i32, i32, i32, i32, i32); 4] = [
        (0x1, 0x40, 0x80, 59, 60),
        (0x2, 0x10, 0x20, 57, 58),
        (0x1000, 0x2000, 0x4000, 113, 114),
        (0x10000, 0x20000, 0x40000, 117, 118),
    ];
    let mut remaining = meta_state;
    let mut keys = Vec::new();
    for (generic, left, right, left_key, right_key) in FAMILIES {
        let family = meta_state & (generic | left | right);
        remaining &= !(generic | left | right);
        if family & left != 0 || (family & generic != 0 && family & right == 0) {
            keys.push(left_key);
        }
        if family & right != 0 {
            keys.push(right_key);
        }
    }
    (remaining == 0).then_some(keys)
}

fn display(tools: &Tools) -> Result<DisplayGeometry, ToolError> {
    let display: DisplayGeometry = serde_json::from_value(tools.helper.display_snapshot()?)
        .map_err(|_| ToolError::new(ErrorCode::IoError, "framework display snapshot is invalid"))?;
    if !(1..=16_384).contains(&display.width)
        || !(1..=16_384).contains(&display.height)
        || !matches!(display.rotation, 0 | 90 | 180 | 270)
        || display.density_dpi == Some(0)
    {
        return Err(ToolError::new(ErrorCode::IoError, "visual display snapshot is invalid"));
    }
    Ok(display)
}

/// Captures the screen as PNG, checks it is the observed display and stores it as JPEG.
fn capture(tools: &Tools, display: &DisplayGeometry) -> Result<String, ToolError> {
    struct OverlayRestore<'a>(Option<&'a crate::tools::CaptureHide>);
    impl Drop for OverlayRestore<'_> {
        fn drop(&mut self) {
            if let Some(hide) = self.0 {
                hide(false);
            }
        }
    }
    let (png, png_path) = scratch(&tools.base, "png")?;
    let encoded = (|| {
        let ran = {
            if let Some(hide) = tools.capture_hide.as_ref() {
                hide(true);
            }
            let _restore = OverlayRestore(tools.capture_hide.as_ref());
            spawn("/system/bin/screencap", &["-p"], INPUT_TIMEOUT, MAX_IMAGE_BYTES, Some(&png))?
        };
        if !ran.status.success() {
            return Err(ToolError::new(ErrorCode::IoError, "screencap failed"));
        }
        let mut header = [0_u8; 24];
        std::io::Read::read_exact(&mut File::open(&png_path).map_err(io)?, &mut header).map_err(io)?;
        let valid = header.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR");
        let dimension = |at: usize| u32::from_be_bytes([header[at], header[at + 1], header[at + 2], header[at + 3]]);
        if !valid || (dimension(16), dimension(20)) != (display.width, display.height) {
            return Err(ToolError::new(ErrorCode::StaleAuthority, "PNG screen capture display changed"));
        }
        let (bytes, width, height) = encode(tools, &png_path, None)?;
        if (width, height) != (display.width, display.height) {
            return Err(ToolError::new(ErrorCode::IoError, "compressed screen capture changed image dimensions"));
        }
        Ok(bytes)
    })();
    let _ = fs::remove_file(&png_path);
    artifacts::publish(&tools.base, "image", "jpg", &encoded?)
}

/// The image at `source`, cut to `region`, as the bounded JPEG the framework helper writes.
fn encode(
    tools: &Tools,
    source: &Path,
    region: Option<&crate::platform::visual_types::Region>,
) -> Result<(Vec<u8>, u32, u32), ToolError> {
    let (_, output) = scratch(&tools.base, "jpg")?;
    let encoded = (|| {
        let wire = tools.helper.image_transform(source, &output, region)?;
        let field = |name: &str| {
            wire[name]
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .filter(|value| (1..=16_384).contains(value))
                .ok_or_else(|| ToolError::new(ErrorCode::IoError, "framework image result is invalid"))
        };
        let (width, height) = (field("width")?, field("height")?);
        let bytes = fs::read(&output).map_err(io)?;
        if bytes.is_empty()
            || bytes.len() as u64 > MAX_IMAGE_BYTES
            || Some(bytes.len() as u64) != wire["size"].as_u64()
            || !bytes.starts_with(&[0xff, 0xd8])
            || !bytes.ends_with(&[0xff, 0xd9])
        {
            return Err(ToolError::new(ErrorCode::IoError, "visual image bytes are invalid"));
        }
        Ok((bytes, width, height))
    })();
    let _ = fs::remove_file(&output);
    encoded
}

/// A new file under the data root's `tmp/` and its path.
fn scratch(base: &Path, extension: &str) -> Result<(File, PathBuf), ToolError> {
    let directory = base.join("tmp");
    fs::create_dir_all(&directory).map_err(io)?;
    let path = directory.join(format!("visual-{}.{extension}", uuid::Uuid::new_v4().simple()));
    let file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).map_err(io)?;
    Ok((file, path))
}

/// The current UI tree with its first `max_nodes` nodes.
fn tree(tools: &Tools, max_nodes: u32) -> Result<Tree, ToolError> {
    let output = format!("/data/local/tmp/harnessgeek-ui-{}.xml", uuid::Uuid::new_v4().simple());
    let classpath = format!("-Djava.class.path={}", tools.framework_jar.to_string_lossy());
    let dumped = run(
        "/system/bin/app_process",
        &[&classpath, "/system/bin", "com.harnessgeek.helper.HarnessGeekHierarchyChild", &output],
        Duration::from_secs(15),
        1 << 20,
    )
    .and_then(|_| {
        let file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(&output).map_err(io)?;
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut std::io::Read::take(file, MAX_IMAGE_BYTES + 1), &mut bytes).map_err(io)?;
        Ok(bytes)
    });
    let _ = fs::remove_file(&output);
    parse_tree(&dumped?, max_nodes)
}

/// Parses the bounded `uiautomator dump` vocabulary: an optional declaration, one `hierarchy`
/// holding `node`s, attributes and nothing else. Anything malformed fails the whole tree, so a
/// partial tree is never taken for the screen.
fn parse_tree(xml: &[u8], max_nodes: u32) -> Result<Tree, ToolError> {
    let invalid = || ToolError::new(ErrorCode::IoError, "privileged hierarchy is invalid");
    if xml.is_empty() || xml.len() as u64 > MAX_IMAGE_BYTES {
        return Err(ToolError::new(ErrorCode::ResourceLimit, "privileged hierarchy exceeds its bound"));
    }
    let text = std::str::from_utf8(xml).map_err(|_| invalid())?;
    let mut nodes = Vec::new();
    let mut package = None;
    let (mut count, mut stack, mut root_seen, mut cursor) = (0_usize, Vec::new(), false, 0);
    while let Some(relative) = text[cursor..].find('<') {
        let start = cursor + relative;
        if !text[cursor..start].trim().is_empty() {
            return Err(invalid());
        }
        if text[start..].starts_with("<?xml") && cursor == 0 {
            cursor = text[start..].find("?>").map(|end| start + end + 2).ok_or_else(invalid)?;
            continue;
        }
        let end = tag_end(text, start + 1).ok_or_else(invalid)?;
        let raw = text[start + 1..end].trim();
        cursor = end + 1;
        if let Some(name) = raw.strip_prefix('/') {
            if stack.pop() != Some(name.trim()) {
                return Err(invalid());
            }
            continue;
        }
        let self_closing = raw.ends_with('/');
        let body = raw.trim_end_matches('/').trim_end();
        let name_end = body.find(char::is_whitespace).unwrap_or(body.len());
        let attributes = attributes(&body[name_end..]).ok_or_else(invalid)?;
        match &body[..name_end] {
            "hierarchy" if !root_seen && stack.is_empty() && !self_closing => root_seen = true,
            "node" if stack.first() == Some(&"hierarchy") => {
                count += 1;
                if package.is_none() {
                    package = attributes
                        .get("package")
                        .filter(|value| !value.is_empty())
                        .map(|value| truncate_utf8(value, MAX_NODE_TEXT_BYTES));
                }
                if nodes.len() < max_nodes as usize {
                    nodes.push(node(&attributes).ok_or_else(invalid)?);
                }
            }
            _ => return Err(invalid()),
        }
        if !self_closing {
            stack.push(&body[..name_end]);
        }
    }
    if !text[cursor..].trim().is_empty() || !root_seen || !stack.is_empty() || count == 0 {
        return Err(invalid());
    }
    Ok(Tree {
        package,
        nodes,
        truncated: count > max_nodes as usize,
        sha256: Sha256::digest(xml).iter().map(|byte| format!("{byte:02x}")).collect(),
    })
}

/// The index of the `>` that ends the tag whose body starts at `cursor`, outside quotes.
fn tag_end(text: &str, cursor: usize) -> Option<usize> {
    let mut quote = None;
    for (index, byte) in text.bytes().enumerate().skip(cursor) {
        match (quote, byte) {
            (None, b'\'' | b'"') => quote = Some(byte),
            (Some(open), close) if open == close => quote = None,
            (None, b'>') => return Some(index),
            _ => {}
        }
    }
    None
}

/// `name="value"` pairs with the five XML entities and character references decoded.
fn attributes(text: &str) -> Option<BTreeMap<&str, String>> {
    let mut found = BTreeMap::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let (key, after) = rest.split_once('=')?;
        let key = key.trim_end();
        if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b':'))
        {
            return None;
        }
        let after = after.trim_start();
        let quote = after.chars().next().filter(|quote| matches!(quote, '"' | '\''))?;
        let (raw, after) = after[1..].split_once(quote)?;
        if raw.contains('<') || found.insert(key, decode(raw)?).is_some() {
            return None;
        }
        rest = after.trim_start();
    }
    Some(found)
}

fn decode(raw: &str) -> Option<String> {
    let mut decoded = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('&') {
        decoded.push_str(&rest[..start]);
        let end = rest[start..].find(';')? + start;
        decoded.push(match &rest[start + 1..end] {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            hex if hex.starts_with("#x") => char::from_u32(u32::from_str_radix(&hex[2..], 16).ok()?)?,
            number if number.starts_with('#') => char::from_u32(number[1..].parse().ok()?)?,
            _ => return None,
        });
        rest = &rest[end + 1..];
    }
    decoded.push_str(rest);
    Some(decoded)
}

fn truncate_utf8(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}

fn node(attributes: &BTreeMap<&str, String>) -> Option<VisualNode> {
    let text = |key: &str| {
        attributes.get(key).filter(|value| !value.is_empty()).map(|value| truncate_utf8(value, MAX_NODE_TEXT_BYTES))
    };
    let flag = |key: &str| -> Option<Option<bool>> {
        match attributes.get(key).map(String::as_str) {
            None => Some(None),
            Some("true") => Some(Some(true)),
            Some("false") => Some(Some(false)),
            Some(_) => None,
        }
    };
    let pair = |value: &str| -> Option<(i32, i32)> {
        let (first, second) = value.split_once(',')?;
        Some((first.parse().ok()?, second.parse().ok()?))
    };
    let (first, second) = attributes.get("bounds")?.strip_prefix('[')?.strip_suffix(']')?.split_once("][")?;
    let ((left, top), (right, bottom)) = (pair(first)?, pair(second)?);
    Some(VisualNode {
        text: text("text"),
        content_description: text("content-desc"),
        resource_id: text("resource-id"),
        class_name: text("class"),
        package_name: text("package"),
        // An empty rect is how Android reports a node with no visible area.
        bounds: NodeBounds { left, top, right, bottom },
        checkable: flag("checkable")?,
        checked: flag("checked")?,
        clickable: flag("clickable")?,
        enabled: flag("enabled")?,
        focusable: flag("focusable")?,
        focused: flag("focused")?,
        scrollable: flag("scrollable")?,
        long_clickable: flag("long-clickable")?,
        password: flag("password")?,
        selected: flag("selected")?,
        editable: None,
    })
}

/// Checks whether any currently visible window on screen carries Android `FLAG_SECURE`, which
/// causes `screencap` to redact its surface to black.
fn is_foreground_secure() -> bool {
    let Ok(output) = std::process::Command::new("/system/bin/dumpsys").args(["-t", "2", "window", "windows"]).output()
    else {
        return false;
    };
    if !output.status.success() {
        return false;
    }
    has_visible_secure_window(&String::from_utf8_lossy(&output.stdout))
}

fn has_visible_secure_window(dump: &str) -> bool {
    for block in dump.split("Window #").skip(1) {
        let on_screen = block.contains("mHasSurface=true")
            && !block.contains("isOnScreen=false")
            && !block.contains("isVisible=false");
        if !on_screen {
            continue;
        }
        let secure = block.lines().any(|line| {
            let Some((_, rest)) = line.split_once("fl=") else {
                return false;
            };
            rest.split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
                .any(|token| matches!(token, "SECURE" | "FLAG_SECURE"))
        });
        if secure {
            return true;
        }
    }
    false
}

fn stale(reason: &'static str) -> ToolError {
    ToolError::new(ErrorCode::StaleReference, reason)
}

fn io(error: std::io::Error) -> ToolError {
    ToolError::os(ErrorCode::IoError, "visual file operation failed", &error)
}

fn instant(ms: u64) -> String {
    i64::try_from(ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_tree_is_read_whole_or_refused() {
        let xml = br#"<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation="0"><node index="0" text="A &amp; B" package="p" bounds="[0,0][10,20]" clickable="true"><node text="" package="p" bounds="[1,1][2,2]" /></node></hierarchy>"#;
        let tree = parse_tree(xml, 1).unwrap();
        assert_eq!(tree.nodes.len(), 1);
        assert!(tree.truncated);
        assert_eq!(tree.nodes[0].text.as_deref(), Some("A & B"));
        assert_eq!(tree.package.as_deref(), Some("p"));
        assert_eq!(tree.nodes[0].clickable, Some(true));
        for broken in [
            &b"<hierarchy><node bounds=\"[0,0][1,1]\"></hierarchy>"[..],
            b"<hierarchy><other bounds=\"[0,0][1,1]\"/></hierarchy>",
            b"<!DOCTYPE x><hierarchy><node bounds=\"[0,0][1,1]\"/></hierarchy>",
            b"<hierarchy><node bounds=\"[0,0][1,1]\" clickable=\"yes\"/></hierarchy>",
            b"<hierarchy></hierarchy>",
        ] {
            assert!(parse_tree(broken, 10).is_err());
        }
    }

    #[test]
    fn meta_states_become_the_modifier_keys_they_name() {
        assert_eq!(modifier_keys(0), Some(vec![]));
        assert_eq!(modifier_keys(0x3000), Some(vec![113]));
        assert_eq!(modifier_keys(0x5000), Some(vec![114]));
        assert_eq!(modifier_keys(0x1001), Some(vec![59, 113]));
        assert_eq!(modifier_keys(0x100000), None);
    }

    #[test]
    fn node_truncates_oversized_text_and_parse_tree_finds_package_past_max_nodes() {
        let huge = "中".repeat(2_000); // 6000 bytes > MAX_NODE_TEXT_BYTES
        let xml = format!(
            r#"<hierarchy><node text="{huge}" bounds="[0,0][10,10]"><node package="com.example.app" bounds="[0,0][10,10]"/></node></hierarchy>"#
        );
        let parsed = parse_tree(xml.as_bytes(), 1).unwrap();
        assert_eq!(parsed.package.as_deref(), Some("com.example.app"));
        assert!(parsed.nodes[0].text.as_ref().unwrap().len() <= MAX_NODE_TEXT_BYTES);
    }

    #[test]
    fn node_at_ignores_rotating_text_and_detects_secure_window() {
        let make = |text: &str| VisualNode {
            text: Some(text.to_owned()),
            content_description: Some(text.to_owned()),
            resource_id: Some("com.taobao.taobao:id/search_bar".to_owned()),
            class_name: Some("android.widget.TextView".to_owned()),
            package_name: Some("com.taobao.taobao".to_owned()),
            bounds: NodeBounds { left: 10, top: 10, right: 200, bottom: 80 },
            checkable: None,
            checked: None,
            clickable: Some(true),
            enabled: Some(true),
            focusable: None,
            focused: None,
            scrollable: None,
            long_clickable: None,
            password: None,
            selected: None,
            editable: None,
        };
        assert_eq!(node_at(&[make("耐克运动鞋")], (50, 40)), node_at(&[make("耳机蓝牙")], (50, 40)));

        let secure_dump = "  Window #1 Window{abc u0 com.taobao.taobao/com.ali.user.mobile.login.ui.UserLoginActivity}:\n    mHasSurface=true isOnScreen=true isVisible=true\n    mAttrs={(0,0)(fillxfill) ty=BASE_APPLICATION fl=LAYOUT_IN_SCREEN SECURE HARDWARE_ACCELERATED}\n";
        let hidden_secure_dump = "  Window #1 Window{abc u0 com.taobao.taobao/Login}:\n    mHasSurface=true isOnScreen=false isVisible=false\n    mAttrs={(0,0)(fillxfill) fl=SECURE}\n";
        let normal_dump = "  Window #1 Window{abc u0 com.android.launcher}:\n    mHasSurface=true isOnScreen=true isVisible=true\n    mAttrs={(0,0)(fillxfill) fl=LAYOUT_IN_SCREEN HARDWARE_ACCELERATED}\n";
        assert!(has_visible_secure_window(secure_dump));
        assert!(!has_visible_secure_window(hidden_secure_dump));
        assert!(!has_visible_secure_window(normal_dump));
    }
}
