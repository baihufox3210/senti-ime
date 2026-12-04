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

    readonly property color bg: dark ? "#1e1f22" : "#f5f6f8"
    readonly property color surface: dark ? "#2b2d31" : "#ffffff"
    readonly property color surfaceHover: dark ? "#35373c" : "#eceef2"
    readonly property color border: dark ? "#3f4147" : "#dcdfe5"
    readonly property color text: dark ? "#f2f3f5" : "#1f2329"
    readonly property color textDim: dark ? "#9da1a9" : "#6b7280"
    readonly property color accent: dark ? "#6b8cff" : "#3b5bdb"
    readonly property color accentText: "#ffffff"
    readonly property color danger: dark ? "#f06b6b" : "#d6336c"
    readonly property color dangerText: "#ffffff"
    readonly property color scrim: dark ? "#aa000000" : "#66000000"

    readonly property int radius: 8
    readonly property int pad: 16
    readonly property int controlHeight: 36
}
