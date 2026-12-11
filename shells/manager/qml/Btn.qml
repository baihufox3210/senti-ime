import QtQuick
import SentiManager
import QtQuick.Controls.Basic

Button {
    id: root

    property string tone: "secondary"
    property string iconName: ""
    readonly property bool iconOnly: iconName.length > 0 && text.length === 0

    readonly property bool active: hovered || down
    readonly property bool solid: tone === "primary" || tone === "dangerSolid"
    readonly property color base: {
        if (solid && !enabled) return Theme.fill
        switch (tone) {
        case "primary": return active ? Theme.accentHover : Theme.accent
        case "dangerSolid": return Theme.danger
        case "danger": return active ? Theme.dangerSoft : Theme.alpha(Theme.danger, 0)
        case "ghost": return active ? Theme.fill : Theme.alpha(Theme.fill, 0)
        default: return active ? Theme.fillHover : Theme.fill
        }
    }
    readonly property color label: solid && !enabled ? Theme.textFaint
                                   : tone === "primary" ? Theme.accentText
                                   : tone === "dangerSolid" ? Theme.dangerText
                                   : tone === "danger" ? Theme.danger
                                   : tone === "ghost" ? (active ? Theme.text : Theme.textDim)
                                   : Theme.text

    implicitHeight: Theme.controlHeight
    implicitWidth: iconOnly ? implicitHeight : Math.max(64, contentItem.implicitWidth + 28)
    hoverEnabled: true
    focusPolicy: Qt.TabFocus
    font.pixelSize: 13
    font.weight: Font.Medium
    Accessible.name: text.length > 0 ? text : ToolTip.text

    ToolTip.visible: iconOnly && hovered && ToolTip.text.length > 0
    ToolTip.delay: 500

    HoverHandler { cursorShape: root.enabled ? Qt.PointingHandCursor : Qt.ArrowCursor }

    contentItem: Row {
        spacing: 6
        opacity: root.enabled || root.solid ? 1 : 0.45

        Icon {
            visible: root.iconName.length > 0
            anchors.verticalCenter: parent.verticalCenter
            name: root.iconName
            size: 16
            color: root.label
        }
        Text {
            visible: root.text.length > 0
            anchors.verticalCenter: parent.verticalCenter
            text: root.text
            font: root.font
            color: root.label
            elide: Text.ElideRight
        }
    }

    leftPadding: iconOnly ? (width - 16) / 2 : 14
    rightPadding: iconOnly ? (width - 16) / 2 : 14

    background: Rectangle {
        radius: Theme.radius
        color: root.base
        opacity: root.enabled || root.solid ? 1 : 0.55
        scale: root.down ? 0.97 : 1

        Behavior on color { ColorAnimation { duration: 120 } }
        Behavior on scale { NumberAnimation { duration: 90 } }

        Rectangle {
            anchors.fill: parent
            anchors.margins: -3
            radius: parent.radius + 3
            color: "transparent"
            border.width: 2
            border.color: Theme.alpha(Theme.accent, 0.55)
            visible: root.visualFocus
        }
    }
}
