import QtQuick
import QtQuick.Shapes
import SentiManager

Item {
    id: root

    property string name: ""
    property color color: Theme.text
    property real size: 18
    property real weight: 1.3

    readonly property var paths: ({
        "words": "M4 5.5A1.5 1.5 0 0 1 5.5 4H11v16H5.5A1.5 1.5 0 0 1 4 18.5Z M13 4h5.5A1.5 1.5 0 0 1 20 5.5v13a1.5 1.5 0 0 1-1.5 1.5H13Z M6.5 8h2 M6.5 11h2 M15.5 8h2 M15.5 11h2",
        "model": "M12 3.5l1.9 5.1 5.1 1.9-5.1 1.9-1.9 5.1-1.9-5.1-5.1-1.9 5.1-1.9Z M18.5 15.5l.7 1.8 1.8.7-1.8.7-.7 1.8-.7-1.8-1.8-.7 1.8-.7Z",
        "keyboard": "M3.5 7A1.5 1.5 0 0 1 5 5.5h14A1.5 1.5 0 0 1 20.5 7v10a1.5 1.5 0 0 1-1.5 1.5H5A1.5 1.5 0 0 1 3.5 17Z M7 9.5h.01 M10.3 9.5h.01 M13.7 9.5h.01 M17 9.5h.01 M7 12.5h.01 M10.3 12.5h.01 M13.7 12.5h.01 M17 12.5h.01 M8.5 15.5h7",
        "refresh": "M19.5 11A7.5 7.5 0 0 0 5.8 7 M5 3.8V7.5h3.7 M4.5 13a7.5 7.5 0 0 0 13.7 4 M19 20.2v-3.7h-3.7",
        "folder": "M3.5 7.5A1.5 1.5 0 0 1 5 6h4l2 2h8a1.5 1.5 0 0 1 1.5 1.5v8A1.5 1.5 0 0 1 19 19H5a1.5 1.5 0 0 1-1.5-1.5Z",
        "download": "M12 4v11 M7.5 10.5 12 15l4.5-4.5 M5 19.5h14",
        "trash": "M4.5 7h15 M9.5 7V5h5v2 M6.5 7l.8 12a1.5 1.5 0 0 0 1.5 1.4h6.4a1.5 1.5 0 0 0 1.5-1.4l.8-12",
        "close": "M7 7l10 10 M17 7 7 17",
        "sun": "M12 8.5a3.5 3.5 0 1 1 0 7a3.5 3.5 0 1 1 0-7Z M12 3v2 M12 19v2 M3 12h2 M19 12h2 M5.6 5.6 7 7 M17 17l1.4 1.4 M5.6 18.4 7 17 M17 7l1.4-1.4",
        "moon": "M19.5 14.5A8 8 0 0 1 9.5 4.5a8 8 0 1 0 10 10Z",
        "monitor": "M4.5 5.5h15A1 1 0 0 1 20.5 6.5v9a1 1 0 0 1-1 1h-15a1 1 0 0 1-1-1v-9a1 1 0 0 1 1-1Z M9 20h6 M12 16.5V20",
        "plus": "M12 5.5v13 M5.5 12h13",
        "check": "M5.5 12.5l4 4L18.5 7.5",
        "send": "M12 19V5.5 M6.5 11 12 5.5l5.5 5.5",
        "alert": "M12 3.5a8.5 8.5 0 1 1 0 17a8.5 8.5 0 1 1 0-17Z M12 8v4.5 M12 15.8h.01",
        "chat": "M5 5.5h14A1.5 1.5 0 0 1 20.5 7v8.5A1.5 1.5 0 0 1 19 17h-7l-4.5 3.5V17H5a1.5 1.5 0 0 1-1.5-1.5V7A1.5 1.5 0 0 1 5 5.5Z"
    })

    implicitWidth: size
    implicitHeight: size

    Shape {
        anchors.centerIn: parent
        width: 24
        height: 24
        scale: root.size / 24
        preferredRendererType: Shape.CurveRenderer

        ShapePath {
            strokeColor: root.color
            strokeWidth: root.weight * 24 / root.size
            fillColor: "transparent"
            capStyle: ShapePath.RoundCap
            joinStyle: ShapePath.RoundJoin
            PathSvg { path: root.paths[root.name] || "" }
        }
    }
}
