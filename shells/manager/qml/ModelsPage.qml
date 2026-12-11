import QtQuick
import SentiManager
import QtQuick.Controls.Basic
import QtQuick.Layouts

Item {
    id: root

    signal notify(string message)

    readonly property bool busy: models.state === 1
    readonly property bool canSwitch: models.connected && !models.locked && models.state !== 0 && !busy

    function activate() {
        models.refresh()
    }

    function megabytes(bytes) {
        return Math.round(bytes / 1000000) + " MB"
    }

    function stateText() {
        if (!models.connected) return "無法連線到輸入法服務"
        switch (models.state) {
        case 0: return "已用 --no-llm 停用語言模型"
        case 1: return "載入中…"
        case 2: return models.device.length > 0 ? "使用中 · " + models.device : "使用中"
        case 3: return "閒置中，打字時自動載入"
        default: return "未載入"
        }
    }

    Connections {
        target: models
        function onFailed(message) { root.notify(message.length > 0 ? message : "操作失敗") }
        function onNotice(message) { root.notify(message) }
    }

    component Divider: Rectangle {
        Layout.fillWidth: true
        implicitHeight: 1
        color: Theme.border
    }

    component SectionTitle: Text {
        color: Theme.text
        font.bold: true
    }

    component Ring: Rectangle {
        property bool on: false
        implicitWidth: 16
        implicitHeight: 16
        radius: 8
        color: "transparent"
        border.width: 1.5
        border.color: on ? Theme.accent : Theme.border

        Rectangle {
            anchors.centerIn: parent
            width: 8
            height: 8
            radius: 4
            color: Theme.accent
            visible: parent.on
        }
    }

    component Track: Item {
        property real value: 0
        property bool running: false
        implicitHeight: 2
        clip: true

        Rectangle {
            anchors.fill: parent
            color: Theme.border
        }
        Rectangle {
            visible: !parent.running
            width: parent.width * Math.max(0, Math.min(1, parent.value))
            height: parent.height
            color: Theme.accent
        }
        Rectangle {
            id: sweep
            visible: parent.running
            width: parent.width * 0.3
            height: parent.height
            color: Theme.accent
            NumberAnimation on x {
                running: sweep.visible
                loops: Animation.Infinite
                from: -sweep.width
                to: sweep.parent.width
                duration: 1100
            }
        }
    }

    component CatalogRow: ColumnLayout {
        id: remoteRow
        required property var modelData
        readonly property bool active: models.downloading === modelData.file
        Layout.fillWidth: true
        spacing: 0

        RowLayout {
            Layout.fillWidth: true
            Layout.preferredHeight: 56
            spacing: 12

            ColumnLayout {
                Layout.fillWidth: true
                spacing: 0
                Text {
                    Layout.fillWidth: true
                    text: remoteRow.modelData.title
                    color: Theme.text
                    font.pixelSize: 15
                    elide: Text.ElideRight
                }
                Text {
                    Layout.fillWidth: true
                    text: root.megabytes(remoteRow.modelData.size) + " · " + remoteRow.modelData.detail
                    color: Theme.textDim
                    font.pixelSize: 12
                    elide: Text.ElideRight
                }
            }
            Track {
                visible: remoteRow.active
                Layout.preferredWidth: 80
                value: models.progress
            }
            Text {
                visible: remoteRow.active
                text: Math.floor(models.progress * 100) + "%"
                color: Theme.textDim
                font.pixelSize: 12
                font.features: { "tnum": 1 }
            }
            Btn {
                visible: remoteRow.active
                text: "取消"
                onClicked: models.cancelDownload()
            }
            Text {
                visible: !remoteRow.active && remoteRow.modelData.installed
                text: "已在本機"
                color: Theme.textDim
                font.pixelSize: 12
            }
            Btn {
                visible: !remoteRow.active && !remoteRow.modelData.installed
                text: "下載"
                enabled: models.downloading.length === 0
                onClicked: models.download(remoteRow.modelData.file)
            }
        }
        Divider {}
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 0

        RowLayout {
            Layout.fillWidth: true
            Layout.margins: Theme.pad
            Layout.bottomMargin: 12
            spacing: 8
            SectionTitle { text: "本機模型" }
            Text {
                text: models.local.length > 0 ? models.local.length + " 個" : ""
                color: Theme.textDim
            }
            Item { Layout.fillWidth: true }
            Btn {
                text: models.downloading.length > 0
                      ? "下載中 " + Math.floor(models.progress * 100) + "%" : "下載模型"
                onClicked: downloadDialog.open()
            }
            Btn {
                text: "開啟資料夾"
                onClicked: models.openFolder()
            }
            Btn {
                text: "重新整理"
                onClicked: models.refresh()
            }
        }

        Flickable {
            Layout.fillWidth: true
            Layout.fillHeight: true
            contentHeight: list.implicitHeight
            boundsBehavior: Flickable.StopAtBounds
            clip: true
            ScrollBar.vertical: ScrollBar {}

            ColumnLayout {
                id: list
                x: Theme.pad
                width: parent.width - Theme.pad * 2
                spacing: 0

                Divider {}

                Repeater {
                    model: models.local
                    delegate: ColumnLayout {
                        id: localRow
                        required property var modelData
                        Layout.fillWidth: true
                        spacing: 0

                        Rectangle {
                            Layout.fillWidth: true
                            implicitHeight: 56
                            color: hover.hovered ? Theme.surfaceHover : "transparent"

                            HoverHandler { id: hover }
                            TapHandler {
                                enabled: root.canSwitch && !localRow.modelData.active
                                onTapped: models.use(localRow.modelData.path)
                            }

                            RowLayout {
                                anchors.fill: parent
                                anchors.leftMargin: 4
                                anchors.rightMargin: 4
                                spacing: 12

                                Ring { on: localRow.modelData.active }
                                ColumnLayout {
                                    Layout.fillWidth: true
                                    spacing: 0
                                    Text {
                                        Layout.fillWidth: true
                                        text: localRow.modelData.name
                                        color: Theme.text
                                        font.pixelSize: 15
                                        elide: Text.ElideRight
                                    }
                                    Text {
                                        Layout.fillWidth: true
                                        text: localRow.modelData.file + " · "
                                              + root.megabytes(localRow.modelData.size) + " · "
                                              + (localRow.modelData.system ? "系統內建" : "個人")
                                        color: Theme.textDim
                                        font.pixelSize: 12
                                        elide: Text.ElideMiddle
                                    }
                                }
                                Text {
                                    visible: localRow.modelData.active
                                    text: "使用中"
                                    color: Theme.accent
                                    font.pixelSize: 12
                                }
                                Btn {
                                    visible: !localRow.modelData.active
                                    text: "使用"
                                    enabled: root.canSwitch
                                    onClicked: models.use(localRow.modelData.path)
                                }
                                Btn {
                                    visible: !localRow.modelData.system && !localRow.modelData.active
                                    text: "刪除"
                                    tone: "danger"
                                    onClicked: {
                                        removeDialog.path = localRow.modelData.path
                                        removeDialog.name = localRow.modelData.name
                                        removeDialog.open()
                                    }
                                }
                            }
                        }
                        Divider {}
                    }
                }

                Text {
                    Layout.fillWidth: true
                    Layout.topMargin: 14
                    Layout.bottomMargin: 14
                    visible: models.local.length === 0
                    horizontalAlignment: Text.AlignHCenter
                    text: "找不到任何 .gguf 模型，可以按「下載模型」取得"
                    color: Theme.textDim
                }
                Divider { visible: models.local.length === 0 }
            }
        }

        Divider {}

        ColumnLayout {
            Layout.fillWidth: true
            Layout.leftMargin: Theme.pad
            Layout.rightMargin: Theme.pad
            Layout.topMargin: 10
            Layout.bottomMargin: 10
            spacing: 4

            RowLayout {
                Layout.fillWidth: true
                spacing: 8
                Text {
                    text: "目前使用"
                    color: Theme.textDim
                    font.pixelSize: 12
                }
                Text {
                    Layout.fillWidth: true
                    text: models.activeName.length > 0 ? models.activeName : "沒有語言模型"
                    color: Theme.text
                    font.pixelSize: 12
                    elide: Text.ElideRight
                }
                Text {
                    text: root.stateText()
                    color: models.state === 4 && models.connected ? Theme.danger : Theme.textDim
                    font.pixelSize: 12
                }
            }
            Track {
                Layout.fillWidth: true
                visible: root.busy
                running: true
            }
            Text {
                Layout.fillWidth: true
                visible: models.error.length > 0
                text: models.error
                color: Theme.danger
                font.pixelSize: 12
                wrapMode: Text.Wrap
            }
            Text {
                Layout.fillWidth: true
                visible: models.locked && models.state !== 0
                text: "模型由 --model 或 IME_LLAMA_MODEL 指定，無法在這裡切換。"
                color: Theme.textDim
                font.pixelSize: 12
                wrapMode: Text.Wrap
            }
        }
    }

    Dialog {
        id: downloadDialog
        modal: true
        anchors.centerIn: Overlay.overlay
        width: Math.min(480, Overlay.overlay ? Overlay.overlay.width - 32 : 480)
        padding: Theme.pad

        Overlay.modal: Rectangle { color: Theme.scrim }

        background: Rectangle {
            radius: Theme.radius + 4
            color: Theme.surface
            border.color: Theme.border
        }

        contentItem: ColumnLayout {
            spacing: 12

            Text {
                text: "下載模型"
                color: Theme.text
                font.pixelSize: 16
                font.bold: true
                Layout.fillWidth: true
            }
            ColumnLayout {
                Layout.fillWidth: true
                spacing: 0
                Divider {}
                Repeater {
                    model: models.catalog
                    delegate: CatalogRow {}
                }
            }
            Btn {
                Layout.alignment: Qt.AlignRight
                text: "關閉"
                onClicked: downloadDialog.close()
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
