pragma Singleton
import QtQuick
import QtCore

QtObject {
    id: root

    property Settings store: Settings {
        category: "appearance"
        property string mode: "system"
    }

    readonly property string mode: store.mode === "light" || store.mode === "dark" ? store.mode : "system"
    readonly property bool dark: mode === "dark"
                                 || (mode === "system" && Qt.styleHints.colorScheme === Qt.ColorScheme.Dark)

    function setMode(value) {
        store.mode = value
    }

    function alpha(c, a) {
        return Qt.rgba(c.r, c.g, c.b, a)
    }

    readonly property color sidebar: dark ? "#111419" : "#f0f2f5"
    readonly property color bg: dark ? "#15181e" : "#f8f9fb"
    readonly property color surface: dark ? "#1c2027" : "#ffffff"
    readonly property color surfaceHover: dark ? "#232833" : "#f4f5f8"
    readonly property color raised: dark ? "#232833" : "#ffffff"
    readonly property color fill: dark ? "#272c36" : "#eef0f3"
    readonly property color fillHover: dark ? "#30363f" : "#e4e7ec"
    readonly property color border: dark ? "#2c323c" : "#e3e6eb"
    readonly property color separator: dark ? "#242932" : "#eef0f3"
    readonly property color text: dark ? "#e8eaef" : "#161a21"
    readonly property color textDim: dark ? "#9aa1ad" : "#5d6470"
    readonly property color textFaint: dark ? "#6a717d" : "#9aa0aa"
    readonly property color accent: dark ? "#4a88ff" : "#2f6bf0"
    readonly property color accentHover: dark ? "#6399ff" : "#255ddb"
    readonly property color accentText: "#ffffff"
    readonly property color accentSoft: alpha(accent, dark ? 0.16 : 0.10)
    readonly property color danger: dark ? "#ff7b7b" : "#d03a3a"
    readonly property color dangerText: dark ? "#2a0b0b" : "#ffffff"
    readonly property color dangerSoft: alpha(danger, dark ? 0.14 : 0.09)
    readonly property color warning: dark ? "#f3c25b" : "#b7790b"
    readonly property color success: dark ? "#4cc38a" : "#1f9d5c"
    readonly property color idle: dark ? "#6a717d" : "#a5abb5"
    readonly property color shadow: dark ? "#99000000" : "#26161a21"
    readonly property color scrim: dark ? "#99080a0e" : "#4d161a21"
    readonly property color brandInk: "#14233d"
    readonly property color brandBlue: "#5b9bff"

    readonly property int radius: 8
    readonly property int radiusCard: 12
    readonly property int radiusDialog: 16
    readonly property int pad: 16
    readonly property int gutter: 28
    readonly property int contentWidth: 760
    readonly property int controlHeight: 34

    readonly property int sizeTitle: 22
    readonly property int sizeHeading: 15
    readonly property int sizeBody: 14
    readonly property int sizeCaption: 12
}
