//! 全部矢量图标路径数据（与原 WPF 版 ui/Icons.cs 完全一致）。

// 播放 / 暂停 / 停止
pub const PLAY: &str = "M4,2 L16,10 L4,18 Z";
pub const PAUSE: &str = "M4,3 H8 V17 H4 Z M12,3 H16 V17 H12 Z";
#[allow(dead_code)]
pub const STOP: &str = "M4,4 H16 V16 H4 Z";

// 上一首 / 下一首
pub const PREV: &str = "M5,4 H8 V16 H5 Z M17,4 L7,10 L17,16 Z";
pub const NEXT: &str = "M3,4 L13,10 L3,16 Z M16,4 H19 V16 H16 Z";

// 播放模式
pub const MODE_SEQUENTIAL: &str = "M3,10 H17 M13,6 L17,10 L13,14";
pub const MODE_REPEAT_LIST: &str =
    "M4,7 A6,6 0 0 1 16,7 M16,13 A6,6 0 0 1 4,13 M14,4 L16,7 L13,8 M6,16 L4,13 L7,12";
pub const MODE_REPEAT_ONE: &str =
    "M4,7 A6,6 0 0 1 16,7 M16,13 A6,6 0 0 1 4,13 M14,4 L16,7 L13,8 M6,16 L4,13 L7,12 M10,8 V12 M9,9 L10,8 L11,9";

// 音量
pub const VOLUME_HIGH: &str =
    "M3,7 H6 L10,4 V16 L6,13 H3 Z M13,7 A4,4 0 0 1 13,13 M15,5 A7,7 0 0 1 15,15";
pub const VOLUME_MUTE: &str = "M3,7 H6 L10,4 V16 L6,13 H3 Z M13,8 L17,12 M17,8 L13,12";

// 窗口标题栏按钮
pub const CLOSE: &str = "M3,3 L13,13 M13,3 L3,13";
pub const MINIMIZE: &str = "M3,8 H13";
pub const MAXIMIZE: &str = "M3,3 H13 V13 H3 Z";
pub const RESTORE: &str = "M5,3 H13 V11 M3,5 H11 V13 H3 Z";

// 工具栏
pub const MORE: &str =
    "M4,9 A1.4,1.4 0 1 0 4.01,9 M9,9 A1.4,1.4 0 1 0 9.01,9 M14,9 A1.4,1.4 0 1 0 14.01,9";
pub const CHEVRON_DOWN: &str = "M4,6 L8.5,10.5 L13,6";
pub const SORT_ASC: &str = "M10,15 V4 M5,9 L10,4 L15,9";
pub const SORT_DESC: &str = "M10,4 V15 M5,10 L10,15 L15,10";
pub const LOCATE: &str = "M8,2 V5 M8,15 V18 M2,8 H5 M15,8 H18 M4.5,4.5 L6.5,6.5 M13.5,13.5 L15.5,15.5 M15.5,4.5 L13.5,6.5 M6.5,13.5 L4.5,15.5 M8,11 A3,3 0 1 0 8.01,11";
pub const LYRIC: &str = "M3,4 H17 M3,8 H13 M3,12 H17 M3,16 H10";

// 列表行内小号播放三角
pub const PLAY_SMALL: &str = "M5,3 L15,10 L5,17 Z";
