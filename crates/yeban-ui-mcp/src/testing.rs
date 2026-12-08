//! 判据共用的**零 Slint** 假执行面（`#[cfg(test)]`）。

#![cfg(test)]

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::Value;

use crate::ime::{ImeFocus, ImeState};
use crate::service::UiService;
use crate::surface::{AdminReport, PreviewArguments, PreviewEffect, ReportValue, UiSurface};

use yeban_mcp::jsonrpc::{ErrorObject, Request};
use yeban_mcp::security::{BearerToken, Channel, RunMode, Scope, ScopeSet};
use yeban_ui_test_port::image::{Rect, Rgb8Image, Size};
use yeban_ui_test_port::port::{KeyCode, Permission, PointerButton, PortError};
use yeban_ui_test_port::tree::{ControlNode, ControlTree, Role};

/// 夹具的共享状态：测试与假执行面共用（图像 / 权限 / 调用日志 / 管理动作开关）。
pub(crate) struct Fixture {
    pub(crate) permission: Permission,
    pub(crate) image: Rgb8Image,
    pub(crate) calls: Vec<String>,
    pub(crate) reject_admin: bool,
    /// 下一个管理动作要交出的**结构化回执**（`app-mixer` 工作线新增）。
    pub(crate) report: Option<AdminReport>,
    /// `ui/switch_main_view` 真的会写的那个开关（真执行面上是 `MainWindow.arrangement-view`）。
    pub(crate) arrangement_view: bool,
    /// `ui/force_save` 的保存轮次（真执行面上是 `LiveAdminSurface::save_epoch`）。
    pub(crate) save_epoch: u64,
    /// `ui/reload_engine` 的引擎代数（真执行面上是 `EngineHost` 的 generation）。
    pub(crate) engine_generation: u64,
    /// `[UI-A11Y-002]` 的 IME 合成态 —— **同一份**状态既喂给 `ime_state`（观测）
    pub(crate) ime_composing: bool,
    /// IME 状态机的焦点分类。
    pub(crate) ime_focus: ImeFocus,
    /// `ui/set_track_height` 真的会写的那个数（真执行面上是 `MainWindow` 的
    pub(crate) track_height_px: u32,
    /// `ui/open_project` 真的会打开的那个路径（真执行面上是 `LiveAdminSurface` 换掉的
    pub(crate) opened_path: Option<String>,
    /// **探针**：读方法在返回前调了几次 [`UiSurface::refresh_runtime_tree`]。
    pub(crate) refreshes: usize,
    /// 下一次刷新要换上的运行时树（`None` = 树不动）。
    pub(crate) refreshed_tree: Option<ControlTree>,
    /// 探针序号（每调一次 [`set_refreshed_tree_with_probe`] 自增）。
    pub(crate) refresh_serial: usize,
}

impl Fixture {
    /// `[UI-A11Y-002]` 的驱动点（与 `yeban_app::input::InputContext::begin_composition`
    pub(crate) fn begin_composition(&mut self) {
        self.ime_composing = true;
    }

    /// 合成结束（候选词上屏或取消）。
    pub(crate) fn end_composition(&mut self) {
        self.ime_composing = false;
    }

    /// 切换焦点（与 `InputContext::set_focus` 同语义：焦点离开文本域 ⇒ 结束合成态）。
    pub(crate) fn set_focus(&mut self, focus: ImeFocus) {
        self.ime_focus = focus;
        if focus != ImeFocus::TextInput {
            self.ime_composing = false;
        }
    }

    /// **逐字段状态快照**（`dryRun` 判据的对照物）。
    pub(crate) fn snapshot(&self) -> Value {
        serde_json::json!({
            "permission": self.permission.as_str(),
            "arrangementView": self.arrangement_view,
            "saveEpoch": self.save_epoch,
            "engineGeneration": self.engine_generation,
            "trackHeightPx": self.track_height_px,
            "openedPath": self.opened_path,
            "imeComposing": self.ime_composing,
            "imeFocus": self.ime_focus.as_str(),
            "calls": self.calls,
            "hasReport": self.report.is_some(),
            "imageFingerprint": crate::surface::fnv1a64(self.image.pixels()),
        })
    }
}

pub(crate) fn fixture_tree() -> ControlTree {
    let mut tree = ControlTree::new();
    tree.insert(ControlNode::new(
        "track-0-fader",
        Role::parse("slider").expect("合法角色"),
        "轨道 0 推子",
    ))
    .expect("插入");
    tree.insert(
        ControlNode::new(
            "mixer-vu-track-0",
            Role::parse("progress-indicator").expect("合法角色"),
            "VU 0",
        )
        .with_bounds(Rect::new(40, 60, 8, 64))
        .as_dynamic(),
    )
    .expect("插入");
    tree.insert(
        ControlNode::new(
            "transport-timecode",
            Role::parse("text").expect("合法角色"),
            "时间码",
        )
        .with_bounds(Rect::new(8, 4, 96, 16))
        .as_dynamic(),
    )
    .expect("插入");
    tree
}

/// 树的某个节点换一份几何（判据 ⑦ 用它证明遮罩矩形来自树而不是常量）。
pub(crate) fn tree_with_bounds(id: &str, bounds: Option<Rect>) -> ControlTree {
    let source = fixture_tree();
    let mut tree = ControlTree::new();
    for node in source.iter() {
        let mut node = node.clone();
        if node.id == id {
            node.bounds = bounds;
        }
        tree.insert(node).expect("插入");
    }
    tree
}

/// 刷新探针的 ID 前缀（完整 ID = 前缀 + 序号，见 [`set_refreshed_tree_with_probe`]）。
pub(crate) const REFRESH_PROBE_PREFIX: &str = "refresh-probe-";

/// 预置"下一次刷新要换上的树"：在夹具树之外**多一个** [`REFRESH_SENTINEL_ID`]。
pub(crate) fn set_refreshed_tree_with_probe(state: &Rc<RefCell<Fixture>>) -> String {
    let serial = {
        let mut state = state.borrow_mut();
        state.refresh_serial += 1;
        state.refresh_serial
    };
    let id = format!("{REFRESH_PROBE_PREFIX}{serial}");
    let mut tree = fixture_tree();
    tree.insert(
        ControlNode::new(
            id.as_str(),
            Role::parse("progress-indicator").expect("合法角色"),
            "刷新探针",
        )
        .with_bounds(Rect::new(0, 0, 4, 4))
        .as_dynamic(),
    )
    .expect("插入");
    state.borrow_mut().refreshed_tree = Some(tree);
    id
}

/// 上一版探针的 ID（`set_refreshed_tree_with_probe` 的序号 − 1）。
pub(crate) fn previous_probe_id(state: &Rc<RefCell<Fixture>>) -> String {
    let serial = state.borrow().refresh_serial;
    format!("{REFRESH_PROBE_PREFIX}{}", serial.saturating_sub(1))
}

/// 探针读数：读方法一共触发了几次刷新（见 [`Fixture::refreshes`]）。
pub(crate) fn refreshes(state: &Rc<RefCell<Fixture>>) -> usize {
    state.borrow().refreshes
}

pub(crate) fn fixture_image() -> Rgb8Image {
    let mut image = Rgb8Image::new(Size::new(200, 120));
    image.fill_rect(Rect::new(0, 0, 200, 120), [24, 26, 32]);
    image.fill_rect(Rect::new(40, 60, 8, 64), [80, 220, 120]);
    image
}

pub(crate) fn shared(permission: Permission) -> Rc<RefCell<Fixture>> {
    Rc::new(RefCell::new(Fixture {
        permission,
        image: fixture_image(),
        calls: Vec::new(),
        reject_admin: false,
        report: None,
        arrangement_view: false,
        save_epoch: 0,
        engine_generation: 0,
        ime_composing: false,
        ime_focus: ImeFocus::MainCanvas,
        track_height_px: 56,
        opened_path: None,
        refreshes: 0,
        refreshed_tree: None,
        refresh_serial: 0,
    }))
}

/// 当前状态的一份**逐字段快照**（`dryRun` 判据的对照物）。
pub(crate) fn snapshot(state: &Rc<RefCell<Fixture>>) -> Value {
    state.borrow().snapshot()
}

/// 调用日志（假执行面收到的动作，按发生顺序）。
pub(crate) fn calls(state: &Rc<RefCell<Fixture>>) -> Vec<String> {
    state.borrow().calls.clone()
}

/// 假执行面：**零 Slint**，因此本文件的全部判据都能在本机真跑。
pub(crate) struct FakeSurface {
    pub(crate) state: Rc<RefCell<Fixture>>,
    pub(crate) tree: ControlTree,
}

impl UiSurface for FakeSurface {
    fn surface_name(&self) -> &'static str {
        "fake-surface"
    }
    fn capture_image(&self) -> Result<Rgb8Image, PortError> {
        Ok(self.state.borrow().image.clone())
    }

    /// 假面的"刷新运行时树"：探针 +1，并在夹具预置了下一棵树时把它换进 `self.tree`。
    fn refresh_runtime_tree(&mut self) -> Result<(), PortError> {
        let mut state = self.state.borrow_mut();
        state.refreshes += 1;
        if let Some(next) = state.refreshed_tree.take() {
            self.tree = next;
        }
        Ok(())
    }

    /// 交出（并取走）夹具里预置的回执 —— 与真实执行面同语义。
    fn take_admin_report(&mut self) -> Option<AdminReport> {
        self.state.borrow_mut().report.take()
    }

    /// `[UI-A11Y-002]` 的 IME 合成态 —— 读的是夹具里**那一份**状态
    fn ime_state(&self) -> Option<ImeState> {
        let state = self.state.borrow();
        Some(ImeState {
            composing: state.ime_composing,
            focus: state.ime_focus,
        })
    }

    /// `dryRun` 的只读影响预览：与 `*_impl` **共用同一份夹具状态**，
    fn preview_effect(
        &self,
        method: &str,
        arguments: &PreviewArguments,
    ) -> Result<Option<PreviewEffect>, PortError> {
        let state = self.state.borrow();
        let effect = match method {
            crate::methods::METHOD_SWITCH_MAIN_VIEW => {
                let view = arguments.text("view");
                PreviewEffect::new(vec![
                    (
                        "view",
                        ReportValue::Text(view.unwrap_or_default().to_owned()),
                    ),
                    (
                        "arrangementView",
                        ReportValue::Bool(view == Some("arrangement")),
                    ),
                ])
            }
            crate::methods::METHOD_FORCE_SAVE => {
                if state.reject_admin {
                    return Err(PortError::Rejected {
                        message: "强制保存需要工程存储层".to_owned(),
                    });
                }
                PreviewEffect::new(vec![(
                    "saveEpoch",
                    ReportValue::Uint(state.save_epoch.saturating_add(1)),
                )])
            }
            crate::methods::METHOD_RELOAD_ENGINE => PreviewEffect::new(vec![(
                "generation",
                ReportValue::Uint(state.engine_generation.saturating_add(1)),
            )]),
            crate::methods::METHOD_SET_TRACK_HEIGHT => {
                let requested = arguments.number("heightPx").map_or(0, |value| value as u64);
                PreviewEffect::new(vec![
                    (
                        "currentBasePx",
                        ReportValue::Uint(u64::from(state.track_height_px)),
                    ),
                    ("requestedPx", ReportValue::Uint(requested)),
                ])
            }
            crate::methods::METHOD_DISPATCH_KEY_PRESS => {
                let consumed = state.ime_composing && state.ime_focus == ImeFocus::TextInput;
                PreviewEffect::new(vec![
                    ("isComposing", ReportValue::Bool(state.ime_composing)),
                    (
                        "focus",
                        ReportValue::Text(state.ime_focus.as_str().to_owned()),
                    ),
                    (
                        "resolution",
                        ReportValue::Text(
                            if consumed {
                                crate::ime::RESOLUTION_CONSUMED_BY_IME
                            } else {
                                crate::ime::RESOLUTION_PASS_THROUGH
                            }
                            .to_owned(),
                        ),
                    ),
                ])
            }
            crate::methods::METHOD_DISPATCH_KEY_CHORD => {
                let consumed = state.ime_composing && state.ime_focus == ImeFocus::TextInput;
                let raw = arguments.text("keyName").unwrap_or_default();
                let chord = match yeban_ui_test_port::port::ChordKey::parse(raw) {
                    Ok(key) => yeban_ui_test_port::port::KeyChord::new(
                        key,
                        yeban_ui_test_port::port::KeyChordModifiers {
                            shift: arguments.is_true("shift").unwrap_or(false),
                            ctrl: arguments.is_true("ctrl").unwrap_or(false),
                            alt: arguments.is_true("alt").unwrap_or(false),
                            meta: arguments.is_true("meta").unwrap_or(false),
                        },
                    )
                    .name(),
                    Err(_) => raw.to_owned(),
                };
                PreviewEffect::new(vec![
                    ("chord", ReportValue::Text(chord)),
                    ("isComposing", ReportValue::Bool(state.ime_composing)),
                    (
                        "focus",
                        ReportValue::Text(state.ime_focus.as_str().to_owned()),
                    ),
                    (
                        "resolution",
                        ReportValue::Text(
                            if consumed {
                                crate::ime::RESOLUTION_CONSUMED_BY_IME
                            } else {
                                crate::ime::RESOLUTION_PASS_THROUGH
                            }
                            .to_owned(),
                        ),
                    ),
                ])
            }
            crate::methods::METHOD_OPEN_PROJECT => {
                let path = arguments.text("path").unwrap_or_default();
                PreviewEffect::new(vec![
                    ("path", ReportValue::Text(path.to_owned())),
                    (
                        "saveFirst",
                        ReportValue::Bool(arguments.is_true("saveFirst").unwrap_or(true)),
                    ),
                    (
                        "currentPath",
                        state
                            .opened_path
                            .clone()
                            .map_or(ReportValue::Text(String::new()), ReportValue::Text),
                    ),
                ])
            }
            _ => return Ok(None),
        };
        Ok(Some(effect))
    }
}

impl yeban_ui_test_port::port::UiTestPort for FakeSurface {
    fn permission(&self) -> Permission {
        self.state.borrow().permission
    }
    fn tree(&self) -> &ControlTree {
        &self.tree
    }
    fn capture_png(&self) -> Result<Vec<u8>, PortError> {
        yeban_ui_test_port::png::encode_rgb8_limited(
            &self.state.borrow().image,
            yeban_ui_test_port::png::REPO_MAX_FILE_BYTES,
        )
        .map_err(|error| PortError::Capture {
            message: error.to_string(),
        })
    }
    fn read_property(&self, element_id: &str, name: &str) -> Result<String, PortError> {
        if !self.tree.contains(element_id) {
            return Err(PortError::UnknownElement {
                id: element_id.to_owned(),
            });
        }
        match name {
            "value" | "width" | "height" => Ok(format!("{name}=1")),
            other => Err(PortError::Rejected {
                message: format!("不支持的属性名 `{other}`"),
            }),
        }
    }
    fn dispatch_pointer_down_impl(
        &mut self,
        element_id: &str,
        x_offset: f64,
        y_offset: f64,
        button: PointerButton,
    ) -> Result<(), PortError> {
        self.state.borrow_mut().calls.push(format!(
            "pointer_down:{element_id}:{x_offset}:{y_offset}:{}",
            button.as_str()
        ));
        Ok(())
    }
    fn dispatch_pointer_move_impl(&mut self, x: f64, y: f64) -> Result<(), PortError> {
        self.state
            .borrow_mut()
            .calls
            .push(format!("pointer_move:{x}:{y}"));
        Ok(())
    }
    fn dispatch_pointer_up_impl(&mut self, button: PointerButton) -> Result<(), PortError> {
        self.state
            .borrow_mut()
            .calls
            .push(format!("pointer_up:{}", button.as_str()));
        Ok(())
    }
    fn dispatch_pointer_cancel_impl(&mut self) -> Result<(), PortError> {
        self.state
            .borrow_mut()
            .calls
            .push("pointer_cancel".to_owned());
        Ok(())
    }
    fn dispatch_wheel_impl(
        &self,
        x: f64,
        y: f64,
        delta_x: f64,
        delta_y: f64,
    ) -> Result<(), PortError> {
        self.state
            .borrow_mut()
            .calls
            .push(format!("wheel:{x}:{y}:{delta_x}:{delta_y}"));
        Ok(())
    }
    fn dispatch_key_press_impl(&mut self, key: KeyCode) -> Result<(), PortError> {
        self.state
            .borrow_mut()
            .calls
            .push(format!("key_press:{}", key.as_str()));
        Ok(())
    }
    fn dispatch_key_release_impl(&mut self, key: KeyCode) -> Result<(), PortError> {
        self.state
            .borrow_mut()
            .calls
            .push(format!("key_release:{}", key.as_str()));
        Ok(())
    }
    fn type_char_impl(&mut self, text: &str) -> Result<(), PortError> {
        self.state
            .borrow_mut()
            .calls
            .push(format!("type_char:{text}"));
        Ok(())
    }
    fn dispatch_key_chord_impl(
        &mut self,
        chord: &yeban_ui_test_port::port::KeyChord,
    ) -> Result<bool, PortError> {
        self.state
            .borrow_mut()
            .calls
            .push(format!("key_chord:{}", chord.name()));
        Ok(false)
    }
    fn switch_main_view_impl(&mut self, view: &str) -> Result<(), PortError> {
        let mut state = self.state.borrow_mut();
        if state.reject_admin {
            return Err(PortError::Rejected {
                message: "主视图切换需要模型绑定".to_owned(),
            });
        }
        state.calls.push(format!("switch_main_view:{view}"));
        state.arrangement_view = view == "arrangement";
        Ok(())
    }
    fn force_save_impl(&mut self) -> Result<(), PortError> {
        let mut state = self.state.borrow_mut();
        if state.reject_admin {
            return Err(PortError::Rejected {
                message: "强制保存需要工程存储层".to_owned(),
            });
        }
        state.calls.push("force_save".to_owned());
        state.save_epoch = state.save_epoch.saturating_add(1);
        Ok(())
    }
    fn reload_engine_impl(&mut self) -> Result<(), PortError> {
        let mut state = self.state.borrow_mut();
        state.calls.push("reload_engine".to_owned());
        state.engine_generation = state.engine_generation.saturating_add(1);
        Ok(())
    }
    /// `ui/set_track_height`：**真的**改夹具里的那个数（真执行面上是视图态 + 重投影）。
    fn set_track_height_impl(&mut self, element_id: &str, height_px: u32) -> Result<(), PortError> {
        let mut state = self.state.borrow_mut();
        state
            .calls
            .push(format!("set_track_height:{element_id}:{height_px}"));
        state.track_height_px = height_px;
        Ok(())
    }
    /// `ui/open_project`：**真的**改夹具里"当前打开的路径"那个数（真执行面上是
    fn open_project_impl(&mut self, path: &str, save_first: bool) -> Result<(), PortError> {
        let mut state = self.state.borrow_mut();
        state
            .calls
            .push(format!("open_project:{path}:{save_first}"));
        state.opened_path = Some(path.to_owned());
        Ok(())
    }
}

pub(crate) fn build_service_with_tree(
    state: &Rc<RefCell<Fixture>>,
    granted: ScopeSet,
    mode: RunMode,
    tree: ControlTree,
) -> (UiService, BearerToken) {
    let token = BearerToken::generate().token;
    let surface = FakeSurface {
        state: Rc::clone(state),
        tree,
    };
    (
        UiService::new(token.clone(), granted, mode, Box::new(surface)),
        token,
    )
}

pub(crate) fn build_service(
    state: &Rc<RefCell<Fixture>>,
    granted: ScopeSet,
    mode: RunMode,
) -> (UiService, BearerToken) {
    build_service_with_tree(state, granted, mode, fixture_tree())
}

pub(crate) fn build_read_service(state: &Rc<RefCell<Fixture>>) -> (UiService, BearerToken) {
    build_service(
        state,
        ScopeSet::from_scopes([Scope::UiRead, Scope::UiScreenshot]),
        RunMode::Production,
    )
}

pub(crate) fn authorization(token: &BearerToken) -> String {
    format!("Bearer {}", token.expose())
}

pub(crate) fn request(method: &str, params: Value) -> Request {
    let mut object = serde_json::json!({"jsonrpc": "2.0", "id": 7, "method": method});
    if !params.is_null() {
        object["params"] = params;
    }
    Request::parse(&object.to_string()).expect("构造请求")
}

pub(crate) fn result_of(service: &mut UiService, token: &BearerToken, request: &Request) -> Value {
    let header = authorization(token);
    let outcome = service.handle(Channel::Http, Some(&header), request);
    assert_eq!(outcome.http_status, 200, "期望成功: {outcome:?}");
    outcome.response.expect("有响应").result.expect("有 result")
}

pub(crate) fn error_of(
    service: &mut UiService,
    token: &BearerToken,
    request: &Request,
) -> ErrorObject {
    let header = authorization(token);
    let outcome = service.handle(Channel::Http, Some(&header), request);
    assert!(outcome.http_status >= 400, "期望失败: {outcome:?}");
    outcome
        .response
        .expect("有响应")
        .error_object()
        .expect("有 error")
        .clone()
}
