// OKsavi Linux - motyw ekranu logowania SDDM (Qt6, tylko modul QtQuick).
import QtQuick

Rectangle {
    id: root
    width: 1920
    height: 1080
    color: config.backgroundColor ? config.backgroundColor : "#0b120e"

    readonly property color accent: config.accentColor ? config.accentColor : "#2ecc71"
    readonly property color fieldColor: "#cc111a15"
    readonly property color fieldBorder: "#3a4a40"
    // Jezyk daty z theme.conf.user (zapisuje instalator); bez niego - jezyk procesu powitalnego.
    readonly property var dateLocale: config.locale ? Qt.locale(config.locale) : Qt.locale()

    function dateText() {
        var now = new Date();
        return Qt.formatDateTime(now, "HH:mm") + "  |  " + now.toLocaleDateString(root.dateLocale, "dddd, d MMMM");
    }
    property int sessionIndex: sessionModel.lastIndex >= 0 ? sessionModel.lastIndex : 0

    function sessionNameAt(idx) {
        if (sessionRepeater.count <= 0)
            return "";
        var item = sessionRepeater.itemAt(idx);
        return item ? item.sessionName : "";
    }

    function changeSession(step) {
        if (sessionRepeater.count <= 0)
            return;
        sessionIndex = (sessionIndex + step + sessionRepeater.count) % sessionRepeater.count;
    }

    function doLogin() {
        errorText.text = "";
        sddm.login(userInput.text, passwordInput.text, root.sessionIndex);
    }

    // Niewidoczny Repeater - pozwala odczytac nazwy sesji z sessionModel.
    Item {
        visible: false
        Repeater {
            id: sessionRepeater
            model: sessionModel
            delegate: Item {
                property string sessionName: model.name
            }
        }
    }

    // Tlo: gradient OKsavi (zawsze) + tapeta (jesli uda sie ja wczytac).
    Gradient {
        id: fallbackGradient
        GradientStop { position: 0.0; color: "#0b120e" }
        GradientStop { position: 0.6; color: "#10301d" }
        GradientStop { position: 1.0; color: "#1e8449" }
    }
    Rectangle {
        anchors.fill: parent
        gradient: fallbackGradient
    }
    Image {
        id: wallpaper
        anchors.fill: parent
        source: config.background ? config.background : ""
        fillMode: Image.PreserveAspectCrop
        asynchronous: true
        visible: status === Image.Ready
    }
    Rectangle {
        anchors.fill: parent
        color: "#000000"
        opacity: 0.45
    }

    Column {
        id: panel
        anchors.centerIn: parent
        width: 380
        spacing: 14

        Image {
            anchors.horizontalCenter: parent.horizontalCenter
            source: config.logo ? config.logo : ""
            width: 112
            height: 112
            sourceSize.width: 224
            sourceSize.height: 224
            fillMode: Image.PreserveAspectFit
            visible: status === Image.Ready
        }

        Text {
            anchors.horizontalCenter: parent.horizontalCenter
            text: "OKsavi Linux"
            color: "#ffffff"
            font.pixelSize: 30
            font.bold: true
        }

        Text {
            id: clock
            anchors.horizontalCenter: parent.horizontalCenter
            color: root.accent
            font.pixelSize: 18
            text: root.dateText()
        }

        Item { width: 1; height: 10 }

        Rectangle {
            width: parent.width
            height: 46
            radius: 8
            color: root.fieldColor
            border.width: userInput.activeFocus ? 2 : 1
            border.color: userInput.activeFocus ? root.accent : root.fieldBorder

            TextInput {
                id: userInput
                anchors.fill: parent
                anchors.leftMargin: 14
                anchors.rightMargin: 14
                verticalAlignment: TextInput.AlignVCenter
                color: "#ffffff"
                selectionColor: root.accent
                font.pixelSize: 17
                clip: true
                text: userModel.lastUser
                KeyNavigation.tab: passwordInput
                Keys.onReturnPressed: passwordInput.forceActiveFocus()
                Keys.onEnterPressed: passwordInput.forceActiveFocus()
            }
            Text {
                anchors.fill: userInput
                verticalAlignment: Text.AlignVCenter
                text: "Nazwa uzytkownika"
                color: "#8a968f"
                font.pixelSize: 17
                visible: userInput.text.length === 0
            }
        }

        Rectangle {
            width: parent.width
            height: 46
            radius: 8
            color: root.fieldColor
            border.width: passwordInput.activeFocus ? 2 : 1
            border.color: passwordInput.activeFocus ? root.accent : root.fieldBorder

            TextInput {
                id: passwordInput
                anchors.fill: parent
                anchors.leftMargin: 14
                anchors.rightMargin: 14
                verticalAlignment: TextInput.AlignVCenter
                color: "#ffffff"
                selectionColor: root.accent
                font.pixelSize: 17
                echoMode: TextInput.Password
                passwordCharacter: "•"
                clip: true
                KeyNavigation.backtab: userInput
                KeyNavigation.tab: loginButton
                Keys.onReturnPressed: root.doLogin()
                Keys.onEnterPressed: root.doLogin()
            }
            Text {
                anchors.fill: passwordInput
                verticalAlignment: Text.AlignVCenter
                text: "Haslo"
                color: "#8a968f"
                font.pixelSize: 17
                visible: passwordInput.text.length === 0
            }
        }

        Rectangle {
            id: loginButton
            width: parent.width
            height: 46
            radius: 8
            color: loginArea.pressed ? Qt.darker(root.accent, 1.3) : (loginArea.containsMouse || activeFocus ? Qt.lighter(root.accent, 1.1) : root.accent)
            activeFocusOnTab: true
            Keys.onReturnPressed: root.doLogin()
            Keys.onEnterPressed: root.doLogin()
            Keys.onSpacePressed: root.doLogin()

            Text {
                anchors.centerIn: parent
                text: "Zaloguj"
                color: "#0b120e"
                font.pixelSize: 17
                font.bold: true
            }
            MouseArea {
                id: loginArea
                anchors.fill: parent
                hoverEnabled: true
                onClicked: root.doLogin()
            }
        }

        Text {
            id: errorText
            width: parent.width
            horizontalAlignment: Text.AlignHCenter
            color: "#ff6b6b"
            font.pixelSize: 15
            text: ""
            visible: text.length > 0
        }

        Row {
            anchors.horizontalCenter: parent.horizontalCenter
            spacing: 16
            visible: sessionRepeater.count > 1

            Text {
                text: "◀"
                color: prevArea.containsMouse ? root.accent : "#cfd8d3"
                font.pixelSize: 16
                MouseArea { id: prevArea; anchors.fill: parent; anchors.margins: -8; hoverEnabled: true; onClicked: root.changeSession(-1) }
            }
            Text {
                text: "Sesja: " + root.sessionNameAt(root.sessionIndex)
                color: "#cfd8d3"
                font.pixelSize: 15
            }
            Text {
                text: "▶"
                color: nextArea.containsMouse ? root.accent : "#cfd8d3"
                font.pixelSize: 16
                MouseArea { id: nextArea; anchors.fill: parent; anchors.margins: -8; hoverEnabled: true; onClicked: root.changeSession(1) }
            }
        }
    }

    Row {
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        anchors.margins: 28
        spacing: 22

        Text {
            text: "Uruchom ponownie"
            visible: sddm.canReboot
            color: rebootArea.containsMouse ? root.accent : "#cfd8d3"
            font.pixelSize: 15
            MouseArea { id: rebootArea; anchors.fill: parent; anchors.margins: -6; hoverEnabled: true; onClicked: sddm.reboot() }
        }
        Text {
            text: "Wylacz"
            visible: sddm.canPowerOff
            color: powerArea.containsMouse ? root.accent : "#cfd8d3"
            font.pixelSize: 15
            MouseArea { id: powerArea; anchors.fill: parent; anchors.margins: -6; hoverEnabled: true; onClicked: sddm.powerOff() }
        }
    }

    Timer {
        interval: 1000
        running: true
        repeat: true
        onTriggered: clock.text = root.dateText()
    }

    Connections {
        target: sddm
        function onLoginFailed() {
            errorText.text = "Nieprawidlowe haslo. Sprobuj ponownie.";
            passwordInput.text = "";
            passwordInput.forceActiveFocus();
        }
    }

    Component.onCompleted: {
        if (userInput.text.length > 0)
            passwordInput.forceActiveFocus();
        else
            userInput.forceActiveFocus();
    }
}
