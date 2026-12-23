var targets = [
    "applications:oksavi-welcome.desktop",
    "applications:oksavi-browser-installer.desktop"
];
var fallback = ["applications:systemsettings.desktop", "preferred://filemanager", "preferred://browser"];
var allPanels = panels();

for (var i = 0; i < allPanels.length; i++) {
    var items = allPanels[i].widgets();
    for (var j = 0; j < items.length; j++) {
        var w = items[j];
        if (w.type !== "org.kde.plasma.icontasks" && w.type !== "org.kde.plasma.taskmanager") {
            continue;
        }
        w.currentConfigGroup = ["General"];
        var raw = w.readConfig("launchers", "");
        var list = [];
        if (Array.isArray(raw)) {
            list = raw.slice();
        } else if (raw && String(raw).length > 0) {
            list = String(raw).split(",");
        }
        if (list.length === 0) {
            list = fallback.slice();
        }
        var changed = false;
        for (var k = 0; k < targets.length; k++) {
            if (list.indexOf(targets[k]) === -1) {
                list.push(targets[k]);
                changed = true;
            }
        }
        if (changed) {
            w.writeConfig("launchers", list);
            w.reloadConfig();
        }
    }
}
