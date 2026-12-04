import QtQuick
import SentiManager
import QtQuick.Controls.Basic

Button {
    id: root

    property string tone: "ghost"

    readonly property bool solid: tone === "primary" || tone === "dangerSolid"
    readonly property color base: tone === "primary" ? Theme.accent
                                  : tone === "dangerSolid" ? Theme.danger
                                  : "transparent"
    readonly property color label: tone === "primary" ? Theme.accentText
                                   : tone === "dangerSolid" ? Theme.dangerText
                                   : tone === "danger" ? Theme.danger
                                   : Theme.text

    implicitHeight: Theme.controlHeight
    implicitWidth: Math.max(implicitHeight, contentItem.implicitWidth + 28)
    hoverEnabled: true
    focusPolicy: Qt.TabFocus

    contentItem: Text {
        text: root.text
        font: root.font
        color: root.label
        opacity: root.enabled ? 1 : 0.4
        horizontalAlignment: Text.AlignHCenter
        verticalAlignment: Text.AlignVCenter
        elide: Text.ElideRight
    }

    background: Rectangle {
        radius: Theme.radius
        color: root.solid ? root.base
               : (root.hovered || root.down ? Theme.surfaceHover : "transparent")
        border.width: root.solid ? (root.visualFocus ? 2 : 0) : 1
        border.color: root.visualFocus ? Theme.accent
                      : root.tone === "danger" ? Theme.danger : Theme.border
        opacity: root.enabled ? (root.down ? 0.8 : 1) : 0.4
    }
}
