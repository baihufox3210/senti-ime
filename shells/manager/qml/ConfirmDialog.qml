import QtQuick
import SentiManager
import QtQuick.Layouts

Sheet {
    id: root

    property string message: ""
    property string confirmText: "確定"
    signal confirmed

    width: Math.min(380, Overlay.overlay ? Overlay.overlay.width - 32 : 380)

    contentItem: ColumnLayout {
        spacing: 0

        Rectangle {
            Layout.preferredWidth: 40
            Layout.preferredHeight: 40
            radius: Theme.radius
            color: Theme.dangerSoft
            Icon {
                anchors.centerIn: parent
                name: "alert"
                size: 20
                color: Theme.danger
            }
        }
        Text {
            Layout.fillWidth: true
            Layout.topMargin: 14
            text: root.title
            color: Theme.text
            font.pixelSize: 16
            font.weight: Font.DemiBold
            wrapMode: Text.Wrap
        }
        Text {
            Layout.fillWidth: true
            Layout.topMargin: 6
            text: root.message
            color: Theme.textDim
            font.pixelSize: 13
            lineHeight: 1.25
            wrapMode: Text.Wrap
        }
        RowLayout {
            Layout.fillWidth: true
            Layout.topMargin: 22
            spacing: 8
            Btn {
                Layout.fillWidth: true
                text: "取消"
                onClicked: root.close()
            }
            Btn {
                Layout.fillWidth: true
                text: root.confirmText
                tone: "dangerSolid"
                onClicked: { root.close(); root.confirmed() }
            }
        }
    }
}
