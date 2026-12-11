import QtQuick
import QtQuick.Shapes
import SentiManager

Item {
    id: root

    property real size: 32

    implicitWidth: size
    implicitHeight: size

    Shape {
        width: 128
        height: 128
        scale: root.size / 128
        transformOrigin: Item.TopLeft
        preferredRendererType: Shape.CurveRenderer

        ShapePath {
            fillColor: Theme.brandInk
            strokeColor: Theme.dark ? Theme.alpha("#ffffff", 0.08) : "transparent"
            strokeWidth: Theme.dark ? 4 : 0
            PathRectangle { x: 4; y: 4; width: 120; height: 120; radius: 30 }
        }
        ShapePath {
            fillColor: "transparent"
            strokeColor: Theme.brandBlue
            strokeWidth: 8
            capStyle: ShapePath.RoundCap
            joinStyle: ShapePath.RoundJoin
            PathSvg { path: "M36 35 32 49H60L56 78Q55 90 44 90H38" }
        }
        ShapePath {
            fillColor: "transparent"
            strokeColor: "#f3f6fb"
            strokeWidth: 8
            capStyle: ShapePath.RoundCap
            PathSvg { path: "M85 63a13 13 0 1 1 0 26a13 13 0 1 1 0-26Z M98 63V89" }
        }
    }
}
