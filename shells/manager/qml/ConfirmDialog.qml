import QtQuick
import SentiManager
import QtQuick.Controls.Basic
import QtQuick.Layouts

Dialog {
    id: root

    property string message: ""
    property string confirmText: "確定"
    signal confirmed

    modal: true
    anchors.centerIn: Overlay.overlay
    width: Math.min(360, Overlay.overlay ? Overlay.overlay.width - 32 : 360)
    padding: Theme.pad

    Overlay.modal: Rectangle { color: Theme.scrim }

    background: Rectangle {
        radius: Theme.radius + 4
        color: Theme.surface
        border.color: Theme.border
    }

    contentItem: ColumnLayout {
        spacing: Theme.pad

        Text {
            text: root.title
            color: Theme.text
            font.pixelSize: 16
            font.bold: true
            Layout.fillWidth: true
        }
        Text {
            text: root.message
            color: Theme.textDim
            wrapMode: Text.Wrap
            Layout.fillWidth: true
        }
        RowLayout {
            Layout.alignment: Qt.AlignRight
            spacing: 8
            Btn { text: "取消"; onClicked: root.close() }
            Btn {
                text: root.confirmText
                tone: "dangerSolid"
                onClicked: { root.close(); root.confirmed() }
            }
        }
    }
}
