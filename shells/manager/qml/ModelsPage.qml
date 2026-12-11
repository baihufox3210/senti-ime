import QtQuick
import SentiManager
import QtQuick.Controls.Basic
import QtQuick.Layouts

Item {
    id: root

    signal notify(string message)
    signal failure(string message)

    readonly property bool busy: models.state === 1
    readonly property bool canSwitch: models.connected && !models.locked && models.state !== 0 && !busy
    readonly property bool downloading: models.downloading.length > 0

    function activate() {
        models.refresh()
    }

    function megabytes(bytes) {
        return Math.round(bytes / 1000000) + " MB"
    }

    function stateText() {
        if (!models.connected) return "無法連線到輸入法服務"
        switch (models.state) {
        case 0: return "已用 --no-llm 停用"
        case 1: return "載入中…"
        case 2: return "使用中"
        case 3: return "閒置中，打字時自動載入"
        default: return "未載入"
        }
    }

    function stateColor() {
        if (!models.connected) return Theme.danger
        switch (models.state) {
        case 1: return Theme.warning
        case 2: return Theme.success
        case 4: return Theme.danger
        default: return Theme.idle
        }
    }

    Connections {
        target: models
        function onFailed(message) { root.failure(message.length > 0 ? message : "操作失敗") }
        function onNotice(message) { root.notify(message) }
    }

    component Track: Item {
        property real value: 0
        property bool running: false
        implicitHeight: 4
        clip: true

        Rectangle {
            anchors.fill: parent
            radius: 2
            color: Theme.fill
        }
        Rectangle {
            visible: !parent.running
            width: parent.width * Math.max(0, Math.min(1, parent.value))
            height: parent.height
            radius: 2
            color: Theme.accent
            Behavior on width { NumberAnimation { duration: 200 } }
        }
        Rectangle {
            id: sweep
            visible: parent.running
            width: parent.width * 0.3
            height: parent.height
            radius: 2
            color: Theme.accent
            NumberAnimation on x {
                running: sweep.visible
                loops: Animation.Infinite
                from: -sweep.width
                to: sweep.parent.width
                duration: 1100
                easing.type: Easing.InOutQuad
            }
        }
    }

    component Radio: Rectangle {
        property bool on: false
        implicitWidth: 18
        implicitHeight: 18
        radius: 9
        color: on ? Theme.accent : "transparent"
        border.width: on ? 0 : 1.5
        border.color: Theme.textFaint

        Rectangle {
            anchors.centerIn: parent
            width: 7
            height: 7
            radius: 3.5
            color: Theme.accentText
            visible: parent.on
        }
    }

    component Pill: Rectangle {
        property alias text: pillText.text
        property color tint: Theme.textDim
        implicitWidth: pillText.implicitWidth + 16
        implicitHeight: 22
        radius: 11
        color: Theme.alpha(tint, Theme.dark ? 0.16 : 0.11)
        Text {
            id: pillText
            anchors.centerIn: parent
            color: parent.tint
            font.pixelSize: 11
            font.weight: Font.DemiBold
        }
    }

    ColumnLayout {
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        anchors.horizontalCenter: parent.horizontalCenter
        width: Math.min(parent.width - Theme.gutter * 2, Theme.contentWidth)
        anchors.topMargin: Theme.gutter
        anchors.bottomMargin: Theme.gutter
        spacing: 0

        PageHeader {
            Layout.fillWidth: true
            title: "語言模型"
            subtitle: "依前後文挑出最合適的字，並在游標後提示接下來的詞。"

            Btn {
                text: "開啟資料夾"
                iconName: "folder"
                tone: "ghost"
                onClicked: models.openFolder()
            }
            Btn {
                text: root.downloading ? "下載中 " + Math.floor(models.progress * 100) + "%" : "下載模型"
                iconName: "download"
                tone: "primary"
                onClicked: downloadDialog.open()
            }
        }

        Card {
            Layout.fillWidth: true
            Layout.topMargin: 22
            implicitHeight: statusColumn.implicitHeight + 40

            ColumnLayout {
                id: statusColumn
                anchors.fill: parent
                anchors.margins: 20
                spacing: 14

                RowLayout {
                    Layout.fillWidth: true
                    spacing: 16

                    Rectangle {
                        implicitWidth: 48
                        implicitHeight: 48
                        radius: 12
                        color: Theme.accentSoft
                        Icon {
                            anchors.centerIn: parent
                            name: "model"
                            size: 24
                            color: Theme.accent
                        }
                    }
                    ColumnLayout {
                        Layout.fillWidth: true
                        spacing: 3
                        Text {
                            text: "目前使用"
                            color: Theme.textDim
                            font.pixelSize: Theme.sizeCaption
                        }
                        Text {
                            Layout.fillWidth: true
                            text: models.activeName.length > 0 ? models.activeName : "沒有語言模型"
                            color: Theme.text
                            font.pixelSize: 17
                            font.weight: Font.DemiBold
                            elide: Text.ElideRight
                        }
                        RowLayout {
                            spacing: 7
                            Rectangle {
                                id: dot
                                implicitWidth: 8
                                implicitHeight: 8
                                radius: 4
                                color: root.stateColor()
                                SequentialAnimation on opacity {
                                    running: root.busy
                                    loops: Animation.Infinite
                                    onRunningChanged: if (!running) dot.opacity = 1
                                    NumberAnimation { to: 0.3; duration: 600; easing.type: Easing.InOutSine }
                                    NumberAnimation { to: 1; duration: 600; easing.type: Easing.InOutSine }
                                }
                            }
                            Text {
                                text: root.stateText()
                                color: Theme.textDim
                                font.pixelSize: 13
                            }
                        }
                    }
                    Pill {
                        visible: models.connected && models.state === 2 && models.device.length > 0
                        text: models.device
                        tint: Theme.accent
                    }
                }
                Track {
                    Layout.fillWidth: true
                    visible: root.busy
                    running: true
                }
                Rectangle {
                    Layout.fillWidth: true
                    visible: models.error.length > 0
                    implicitHeight: errorText.implicitHeight + 20
                    radius: Theme.radius
                    color: Theme.dangerSoft
                    Text {
                        id: errorText
                        anchors.fill: parent
                        anchors.margins: 10
                        text: models.error
                        color: Theme.danger
                        font.pixelSize: Theme.sizeCaption
                        wrapMode: Text.Wrap
                    }
                }
                Text {
                    Layout.fillWidth: true
                    visible: models.locked && models.state !== 0
                    text: "模型由 --model 或 IME_LLAMA_MODEL 指定，無法在這裡切換。"
                    color: Theme.textDim
                    font.pixelSize: Theme.sizeCaption
                    wrapMode: Text.Wrap
                }
            }
        }

        RowLayout {
            Layout.fillWidth: true
            Layout.topMargin: 26
            Layout.bottomMargin: 10
            spacing: 8

            Text {
                text: "本機模型"
                color: Theme.text
                font.pixelSize: Theme.sizeHeading
                font.weight: Font.DemiBold
            }
            Item { Layout.fillWidth: true }
            Btn {
                tone: "ghost"
                iconName: "refresh"
                implicitHeight: 30
                ToolTip.text: "重新整理"
                onClicked: models.refresh()
            }
        }

        Card {
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.maximumHeight: localList.implicitHeight + 12
            Layout.minimumHeight: Math.min(localList.implicitHeight + 12, 140)
            clip: true

            Flickable {
                anchors.fill: parent
                anchors.margins: 1
                anchors.topMargin: 6
                anchors.bottomMargin: 6
                contentHeight: localList.implicitHeight
                boundsBehavior: Flickable.StopAtBounds
                ScrollBar.vertical: ScrollBar {}

                ColumnLayout {
                    id: localList
                    width: parent.width
                    spacing: 0

                    Repeater {
                        model: models.local
                        delegate: Item {
                            id: localRow
                            required property var modelData
                            required property int index
                            readonly property bool pickable: root.canSwitch && !modelData.active
                            Layout.fillWidth: true
                            implicitHeight: 62

                            HoverHandler {
                                id: hover
                                cursorShape: localRow.pickable ? Qt.PointingHandCursor : Qt.ArrowCursor
                            }
                            TapHandler {
                                enabled: localRow.pickable
                                onTapped: models.use(localRow.modelData.path)
                            }

                            Rectangle {
                                anchors.fill: parent
                                anchors.leftMargin: 6
                                anchors.rightMargin: 6
                                radius: Theme.radius
                                color: hover.hovered && localRow.pickable ? Theme.surfaceHover : "transparent"
                            }

                            RowLayout {
                                anchors.fill: parent
                                anchors.leftMargin: 18
                                anchors.rightMargin: 14
                                spacing: 14

                                Radio { on: localRow.modelData.active }
                                ColumnLayout {
                                    Layout.fillWidth: true
                                    spacing: 2
                                    Text {
                                        Layout.fillWidth: true
                                        text: localRow.modelData.name
                                        color: Theme.text
                                        font.pixelSize: 15
                                        font.weight: Font.Medium
                                        elide: Text.ElideRight
                                    }
                                    Text {
                                        Layout.fillWidth: true
                                        text: localRow.modelData.file + "，" + root.megabytes(localRow.modelData.size)
                                        color: Theme.textDim
                                        font.pixelSize: Theme.sizeCaption
                                        elide: Text.ElideMiddle
                                    }
                                }
                                Pill {
                                    text: localRow.modelData.system ? "系統內建" : "個人"
                                }
                                Btn {
                                    visible: !localRow.modelData.active
                                    text: "使用"
                                    implicitHeight: 30
                                    enabled: root.canSwitch
                                    onClicked: models.use(localRow.modelData.path)
                                }
                                Btn {
                                    visible: !localRow.modelData.system && !localRow.modelData.active
                                    iconName: "trash"
                                    tone: "danger"
                                    implicitHeight: 30
                                    ToolTip.text: "刪除"
                                    onClicked: {
                                        removeDialog.path = localRow.modelData.path
                                        removeDialog.name = localRow.modelData.name
                                        removeDialog.open()
                                    }
                                }
                            }

                            Rectangle {
                                anchors.bottom: parent.bottom
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.leftMargin: 50
                                anchors.rightMargin: 14
                                height: 1
                                color: Theme.separator
                                visible: localRow.index < models.local.length - 1
                            }
                        }
                    }

                    Text {
                        Layout.fillWidth: true
                        Layout.topMargin: 18
                        Layout.bottomMargin: 18
                        visible: models.local.length === 0
                        horizontalAlignment: Text.AlignHCenter
                        text: "找不到任何 .gguf 模型，按「下載模型」取得"
                        color: Theme.textDim
                        font.pixelSize: 13
                    }
                }
            }
        }

        Item { Layout.fillHeight: true }
    }

    Sheet {
        id: downloadDialog
        width: Math.min(520, Overlay.overlay ? Overlay.overlay.width - 48 : 520)

        contentItem: ColumnLayout {
            spacing: 0

            RowLayout {
                Layout.fillWidth: true
                Text {
                    Layout.fillWidth: true
                    text: "下載模型"
                    color: Theme.text
                    font.pixelSize: 17
                    font.weight: Font.DemiBold
                }
                Btn {
                    tone: "ghost"
                    iconName: "close"
                    implicitHeight: 30
                    ToolTip.text: "關閉"
                    onClicked: downloadDialog.close()
                }
            }
            Text {
                Layout.fillWidth: true
                Layout.topMargin: 2
                text: "下載後存到個人資料夾，在本機模型清單選用。"
                color: Theme.textDim
                font.pixelSize: 13
                wrapMode: Text.Wrap
            }

            Card {
                Layout.fillWidth: true
                Layout.topMargin: 16
                implicitHeight: catalogList.implicitHeight
                color: Theme.dark ? Theme.surface : Theme.bg

                ColumnLayout {
                    id: catalogList
                    width: parent.width
                    spacing: 0

                    Repeater {
                        model: models.catalog
                        delegate: Item {
                            id: remoteRow
                            required property var modelData
                            required property int index
                            readonly property bool active: models.downloading === modelData.file
                            Layout.fillWidth: true
                            implicitHeight: remoteColumn.implicitHeight + 26

                            ColumnLayout {
                                id: remoteColumn
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.verticalCenter: parent.verticalCenter
                                anchors.leftMargin: 16
                                anchors.rightMargin: 12
                                spacing: 10

                                RowLayout {
                                    Layout.fillWidth: true
                                    spacing: 12

                                    ColumnLayout {
                                        Layout.fillWidth: true
                                        spacing: 2
                                        Text {
                                            Layout.fillWidth: true
                                            text: remoteRow.modelData.title
                                            color: Theme.text
                                            font.pixelSize: 14
                                            font.weight: Font.Medium
                                            elide: Text.ElideRight
                                        }
                                        Text {
                                            Layout.fillWidth: true
                                            text: root.megabytes(remoteRow.modelData.size) + "，" + remoteRow.modelData.detail
                                            color: Theme.textDim
                                            font.pixelSize: Theme.sizeCaption
                                            elide: Text.ElideRight
                                        }
                                    }
                                    Text {
                                        visible: remoteRow.active
                                        text: Math.floor(models.progress * 100) + "%"
                                        color: Theme.textDim
                                        font.pixelSize: Theme.sizeCaption
                                        font.features: { "tnum": 1 }
                                    }
                                    Btn {
                                        visible: remoteRow.active
                                        text: "取消"
                                        implicitHeight: 30
                                        onClicked: models.cancelDownload()
                                    }
                                    RowLayout {
                                        visible: !remoteRow.active && remoteRow.modelData.installed
                                        spacing: 4
                                        Icon {
                                            name: "check"
                                            size: 14
                                            weight: 2
                                            color: Theme.accent
                                        }
                                        Text {
                                            text: "已在本機"
                                            color: Theme.textDim
                                            font.pixelSize: Theme.sizeCaption
                                        }
                                    }
                                    Btn {
                                        visible: !remoteRow.active && !remoteRow.modelData.installed
                                        text: "下載"
                                        iconName: "download"
                                        implicitHeight: 30
                                        enabled: !root.downloading
                                        onClicked: models.download(remoteRow.modelData.file)
                                    }
                                }
                                Track {
                                    Layout.fillWidth: true
                                    visible: remoteRow.active
                                    value: models.progress
                                }
                            }

                            Rectangle {
                                anchors.bottom: parent.bottom
                                anchors.left: parent.left
                                anchors.right: parent.right
                                anchors.leftMargin: 16
                                height: 1
                                color: Theme.separator
                                visible: remoteRow.index < models.catalog.length - 1
                            }
                        }
                    }
                }
            }
        }
    }

    ConfirmDialog {
        id: removeDialog
        property string path: ""
        property string name: ""
        title: "刪除「" + name + "」？"
        message: "模型檔會從個人資料夾刪除，之後需要時可以再下載。"
        confirmText: "刪除"
        onConfirmed: models.remove(path)
    }
}
