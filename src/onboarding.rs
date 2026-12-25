//! 一次性引导（第二轮 R-C，对齐原版 G1）：「只提示一次」的通知。
//!
//! 原版插件用三张一次性气泡告诉用户「这个工具能干什么」，三张各有自己的开关；
//! 插件 API 1.26 又加了第四条「设置节点已迁移」的一次性提示：
//!
//! | 开关（设置键） | 何时提示 | 按钮 |
//! | --- | --- | --- |
//! | `ui.onboardingAnchorTip` | 第一次打开一个**看起来可预览**的文件（mapper XML / Java 源） | `preview-sql @<path>` |
//! | `ui.dialectTip` | 第一次预览时**方言没配**（回落到兜底方言） | 无（改方言的入口是设置页） |
//! | `ui.firstCaptureGuide` | 第一次真的捕获到 SQL 行 | `open-log-panel` |
//! | `ui.settingsMovedTip` | 第一次执行命令时（设置节点从「插件」挪到「工具」） | `open-settings` |
//!
//! 四条都遵守同一条纪律：**提示过一次就记住**（`host::storage`，按安装记，不按窗口），
//! 用户在设置里关掉开关就不再提示；通知被宿主拒绝（权限 / 旧宿主）时**不记账**，
//! 下一次还是新的——否则「拒了一次 = 永远不再提示」会变成一个静默的坑。
//!
//! 代价纪律：`host::storage::get` / `set` 在 Windows 上各要 300–400 ms
//! （`capture_start` 里已量过），所以这里**一个进程只读一次**（`storage::keys`
//! 一次拿全部前缀键），写只发生在真的弹出一次之后。
//!
//! `note_settings_moved` 与 `SETTINGS_MOVED_NOTICE_UNTIL` 是为 1.26 设置节点迁移
//! 临时加的过渡提示，到 `2026.12.26` 发版后整段删除（计划 §四待办）。

use std::cell::Cell;

use openidea_plugin::{Error, EventKind, LogLevel, NotificationAction, NotificationLevel, host};

use crate::commands;
use crate::i18n::t;
use crate::settings;

/// 第一次打开可预览文件时的一次性引导开关。
pub const SETTING_ANCHOR_TIP: &str = "ui.onboardingAnchorTip";
/// 方言无法确定时的一次性提示开关。
pub const SETTING_DIALECT_TIP: &str = "ui.dialectTip";
/// 第一次捕获 SQL 时的一次性提示开关。
pub const SETTING_FIRST_CAPTURE: &str = "ui.firstCaptureGuide";
/// 设置节点迁移到「设置 › 工具」的一次性提示开关。
pub const SETTING_SETTINGS_MOVED_TIP: &str = "ui.settingsMovedTip";
/// 删除时机：2026.12.26 发版后移除 `note_settings_moved`、`open-settings` 命令、
/// `ui.settingsMovedTip` 键与存储标记（见计划 §四待办）。
pub const SETTINGS_MOVED_NOTICE_UNTIL: &str = "2026.12.26";

/// 四个「已提示」标记的存储键（同一个前缀，一次 `storage::keys` 全取回）。
const KEY_PREFIX: &str = "onboarding.";
const SEEN_ANCHOR: &str = "onboarding.anchorTip.shown";
const SEEN_DIALECT: &str = "onboarding.dialectTip.shown";
const SEEN_CAPTURE: &str = "onboarding.firstCaptureGuide.shown";
const SEEN_SETTINGS_MOVED: &str = "onboarding.settingsMoved.shown";

thread_local! {
    /// 四条标记的内存快照：`None` = 还没读过。读一次之后本进程不再碰存储。
    static SEEN: Cell<Option<[bool; 4]>> = const { Cell::new(None) };
}

/// `file-opened` 的订阅在激活时做一次；拒绝记一条 WARN，不影响任何其它功能。
///
/// 这个事件不需要能力，所以「拒绝」只可能是旧宿主或宿主自身的问题——两种情况
/// 都只该失去引导，不该让插件起不来。
pub fn ensure_subscription_at_activate() {
    if let Err(error) = host::subscribe(EventKind::FileOpened) {
        host::log(
            LogLevel::Warn,
            &format!("onboarding: subscribing to file-opened failed: {error}"),
        );
    }
}

/// 事件分发：只看 `file-opened`，其余原样无视。
pub fn on_event(event: &openidea_plugin::Event) {
    if let openidea_plugin::Event::FileOpened(path) = event {
        note_file_opened(path);
    }
}

/// 第一次打开**看起来可预览**的文件时提示一次（判据见 [`looks_previewable`]）。
pub fn note_file_opened(path: &str) {
    if !should_tip(settings::bool_setting(SETTING_ANCHOR_TIP), seen(0)) {
        return;
    }
    if !looks_previewable(path) {
        return;
    }
    let action = NotificationAction::new(t("onboarding.anchor.action"), "preview-sql")
        .argument(format!("@{path}"));
    if host::notify_with_actions(
        NotificationLevel::Info,
        &t("onboarding.anchor.title"),
        &t("onboarding.anchor.body"),
        &[action],
    )
    .is_ok()
    {
        mark(0);
    }
}

/// 第一次真的捕获到 SQL 行时提示一次（`capture-poll` 拿到 `entries > 0` 时调）。
pub fn note_first_capture() {
    if !should_tip(settings::bool_setting(SETTING_FIRST_CAPTURE), seen(2)) {
        return;
    }
    let action = NotificationAction::new(t("onboarding.capture.action"), "open-logs");
    if host::notify_with_actions(
        NotificationLevel::Info,
        &t("onboarding.capture.title"),
        &t("onboarding.capture.body"),
        &[action],
    )
    .is_ok()
    {
        mark(2);
    }
}

/// 方言没配、预览只能用兜底方言时提示一次（`preview-sql` 落到兜底方言时调）。
///
/// 不挂按钮：改方言的唯一入口是设置页，而通知按钮只能跑命令——把路径写在正文里，
/// 比造一个只有跳转意义的命令更省事。
pub fn note_dialect_gap() {
    if !should_tip(settings::bool_setting(SETTING_DIALECT_TIP), seen(1)) {
        return;
    }
    // `host::notify` 没有返回值（宿主要么弹要么不弹，插件拿不到结果），
    // 所以这一条**无条件记账**：标一次就不会再提，避免每次预览都弹。
    host::notify(
        NotificationLevel::Info,
        &t("onboarding.dialect.title"),
        &t("onboarding.dialect.body"),
    );
    mark(1);
}

/// API 1.26 把设置节点从「设置 › 插件」挪到「设置 › 工具」后的一次性迁移提示
/// （挂 `lib.rs::run_command` 入口，任意命令首次执行弹一次）。
///
/// 按钮走 `open-settings`（`host::open_settings(Some("ui-actions"))`）；宿主拒绝
/// 弹通知时不记账，下一次命令还会重试。两版本后随 [`SETTINGS_MOVED_NOTICE_UNTIL`]
/// 一并删除。
pub fn note_settings_moved() {
    let marked = try_tip_once(
        settings::bool_setting(SETTING_SETTINGS_MOVED_TIP),
        seen(3),
        || {
            let action = NotificationAction::new(
                t("onboarding.settingsMoved.action"),
                commands::open_settings::ID,
            );
            host::notify_with_actions(
                NotificationLevel::Info,
                &t("onboarding.settingsMoved.title"),
                &t("onboarding.settingsMoved.body"),
                &[action],
            )
        },
    );
    if marked {
        mark(3);
    }
}

/// 「这次该提示吗」：开关开着 **且** 没提示过。
///
/// 纯函数，为了能测：host 调用在测试里走空实现，判据本身必须可断言。
fn should_tip(enabled: bool, already_shown: bool) -> bool {
    enabled && !already_shown
}

/// 弹一次并决定是否记账：宿主拒绝（`notify` 返回 `Err`）时**不记账**，
/// 让下次命令再试，而不是「拒了一次 = 永远不再提示」。
fn try_tip_once(
    enabled: bool,
    already_shown: bool,
    notify: impl FnOnce() -> Result<(), Error>,
) -> bool {
    if !should_tip(enabled, already_shown) {
        return false;
    }
    notify().is_ok()
}

/// 这个路径看起来值得提示预览吗？
///
/// * `*.java`：一律算（原版引导也是在打开 Java 源时给的，`@Select` 之类就在里面）；
/// * `*.xml`：文件名里带 `mapper` / `-map` / `sqlmap`，或落在 `mapper` / `mappers` /
///   `sqlmap` 目录下。
///
/// 只看路径，不读文件：读文件要么花一次 `read` 配额，要么在打开的瞬间卡一下——
/// 这条提示判错一次的成本只是少弹 / 多弹一次。
fn looks_previewable(path: &str) -> bool {
    let lower = path.replace('\\', "/").to_ascii_lowercase();
    if lower.ends_with(".java") {
        return true;
    }
    if !lower.ends_with(".xml") {
        return false;
    }
    let (dir, file) = match lower.rsplit_once('/') {
        Some((dir, file)) => (dir, file),
        None => ("", lower.as_str()),
    };
    let named = file.contains("mapper") || file.contains("-map") || file.contains("sqlmap");
    let under = dir
        .split('/')
        .any(|segment| segment == "mapper" || segment == "mappers" || segment == "sqlmap");
    named || under
}

/// 第 `index` 条标记弹过了吗？第一次问的时候读一次存储（一个前缀键查询）。
fn seen(index: usize) -> bool {
    SEEN.with(|cell| {
        if let Some(flags) = cell.get() {
            return flags[index];
        }
        let flags = load_seen();
        cell.set(Some(flags));
        flags[index]
    })
}

/// 一次 `storage::keys("onboarding.")` 拿全部四条；读失败按「都没弹过」处理
/// （宁可多提示一次，也不要因为一次读失败就永远不提示）。
fn load_seen() -> [bool; 4] {
    let mut flags = [false; 4];
    let Ok(keys) = host::storage::keys(KEY_PREFIX) else {
        return flags;
    };
    for key in keys {
        match key.as_str() {
            SEEN_ANCHOR => flags[0] = true,
            SEEN_DIALECT => flags[1] = true,
            SEEN_CAPTURE => flags[2] = true,
            SEEN_SETTINGS_MOVED => flags[3] = true,
            _ => {}
        }
    }
    flags
}

/// 记账：内存先更新，存储写失败也不回滚——本次进程内不再提示，下次最多再弹一次。
fn mark(index: usize) {
    SEEN.with(|cell| {
        let mut flags = cell.get().unwrap_or_else(load_seen);
        flags[index] = true;
        cell.set(Some(flags));
    });
    let key = [SEEN_ANCHOR, SEEN_DIALECT, SEEN_CAPTURE, SEEN_SETTINGS_MOVED][index];
    let _ = host::storage::set(key, "1");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tip_has_to_be_enabled_and_new() {
        assert!(should_tip(true, false));
        assert!(!should_tip(true, true), "提示过了就不再提");
        assert!(!should_tip(false, false), "开关关着就不提");
        assert!(!should_tip(false, true));
    }

    #[test]
    fn mapper_xml_and_java_sources_look_previewable() {
        assert!(looks_previewable(
            "src/main/resources/mapper/UserMapper.xml"
        ));
        assert!(looks_previewable(
            r"src\main\resources\mapper\UserMapper.xml"
        ));
        assert!(looks_previewable("src/main/resources/sqlmap/User.xml"));
        assert!(looks_previewable("config/mybatis-config-sqlmap.xml"));
        assert!(looks_previewable(
            "src/main/java/com/example/UserMapper.java"
        ));
    }

    #[test]
    fn other_files_do_not() {
        assert!(!looks_previewable("pom.xml"), "pom 不是 mapper");
        assert!(!looks_previewable("src/main/resources/application.yml"));
        assert!(!looks_previewable("README.md"));
        assert!(!looks_previewable(""));
        assert!(!looks_previewable("src/main/resources/config.xml"));
    }

    /// 用内存快照模拟「已提示」标记，隔离 `MockHost` 全局状态。
    fn attempt(shown: &Cell<bool>, enabled: bool, sent: &mut usize, accepted: bool) {
        let marked = try_tip_once(enabled, shown.get(), || {
            *sent += 1;
            if accepted {
                Ok(())
            } else {
                Err(Error::Denied("no window".into()))
            }
        });
        if marked {
            shown.set(true);
        }
    }

    #[test]
    fn settings_moved_tip_fires_once_and_respects_the_switch() {
        let shown = Cell::new(false);
        let mut sent = 0;
        attempt(&shown, true, &mut sent, true);
        attempt(&shown, true, &mut sent, true);
        assert_eq!(sent, 1, "只弹一次");
        assert!(shown.get());
        attempt(&shown, false, &mut sent, true);
        assert_eq!(sent, 1, "开关关闭不弹");

        let shown = Cell::new(false);
        attempt(&shown, false, &mut sent, true);
        assert_eq!(sent, 1, "开关关闭时一次都不弹");
        assert!(!shown.get());
    }

    #[test]
    fn settings_moved_tip_does_not_record_when_host_refuses() {
        let shown = Cell::new(false);
        let mut sent = 0;
        attempt(&shown, true, &mut sent, false);
        assert_eq!(sent, 1);
        assert!(!shown.get(), "宿主拒绝不记账");
        attempt(&shown, true, &mut sent, true);
        assert_eq!(sent, 2, "拒绝后下一次命令仍可弹");
        assert!(shown.get());
        attempt(&shown, true, &mut sent, true);
        assert_eq!(sent, 2, "成功一次后不再弹");
    }

    #[test]
    fn settings_moved_notice_uses_the_open_settings_command_and_marks_storage() {
        use openidea_plugin::mock::MockHost;

        let host = MockHost::install().with_capabilities(&["storage"]);
        note_settings_moved();
        note_settings_moved();
        let notices = host.notifications_with_actions();
        assert_eq!(notices.len(), 1, "只弹一次");
        assert_eq!(
            notices[0].notification.title,
            t("onboarding.settingsMoved.title")
        );
        assert_eq!(
            notices[0].notification.body,
            t("onboarding.settingsMoved.body")
        );
        assert_eq!(notices[0].actions.len(), 1);
        assert_eq!(notices[0].actions[0].command, commands::open_settings::ID);
        assert_eq!(
            host.storage().get(SEEN_SETTINGS_MOVED).map(String::as_str),
            Some("1")
        );
    }
}
