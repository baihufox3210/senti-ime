import QtQuick
import QtQuick.Layouts
import SentiManager

Item {
    id: header

    property string title: ""
    property string subtitle: ""
    default property alias actions: actionRow.data

    implicitHeight: row.implicitHeight

    RowLayout {
        id: row
        anchors.fill: parent
        spacing: 12

        ColumnLayout {
            Layout.fillWidth: true
            Layout.alignment: Qt.AlignBottom
            spacing: 4

            Text {
                Layout.fillWidth: true
                text: header.title
                color: Theme.text
                font.pixelSize: Theme.sizeTitle
                font.weight: Font.DemiBold
                elide: Text.ElideRight
            }
            Text {
                Layout.fillWidth: true
                visible: text.length > 0
                text: header.subtitle
                color: Theme.textDim
                font.pixelSize: 13
                wrapMode: Text.Wrap
            }
        }

        RowLayout {
            id: actionRow
            Layout.alignment: Qt.AlignBottom
            spacing: 8
        }
    }
}
