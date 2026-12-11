import QtQuick
import QtQuick.Effects
import SentiManager

Item {
    id: root

    property alias color: plate.color
    property alias radius: plate.radius
    property alias border: plate.border
    property real depth: 1

    Rectangle {
        id: caster
        anchors.fill: parent
        radius: plate.radius
        color: Theme.text
        visible: false
    }

    MultiEffect {
        source: caster
        anchors.fill: caster
        shadowEnabled: true
        shadowColor: Theme.shadow
        shadowBlur: 0.9 * root.depth
        shadowVerticalOffset: 6 * root.depth
        shadowOpacity: 1
        autoPaddingEnabled: true
    }

    Rectangle {
        id: plate
        anchors.fill: parent
        color: Theme.raised
        border.width: 1
        border.color: Theme.border
    }
}
