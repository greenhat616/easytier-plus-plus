// Immediate MSI action, after costing. Only a hex representation of the
// directory can enter the deferred PowerShell command. Never evaluate paths.
var folder = Session.TargetPath("INSTALLFOLDER");
function child(id, suffix) {
    if (Session.TargetPath(id).toLowerCase() != (folder + suffix).toLowerCase())
        throw new Error("Unexpected MSI child directory");
}
child("CoresFolder", "cores\\");
child("CoreVersionFolder", "cores\\@CORE_VERSION@\\");
child("SkillsFolder", "skills\\");
child("SkillsEdppCtlFolder", "skills\\edpp-ctl\\");
child("SkillsEdppCtlRefsFolder", "skills\\edpp-ctl\\references\\");
if (!folder || folder.length > 1024) throw new Error("Invalid MSI target");
var hex = "";
for (var i = 0; i < folder.length; i++)
    hex += ("000" + folder.charCodeAt(i).toString(16)).slice(-4);
Session.Property("EtdTargetHex") = hex;
Session.Property("EtdRemoving") = String(Session.Property("REMOVE")).toUpperCase() == "ALL" ? "1" : "";
// The read-only action checks this claim against HKLM before removal.
// Older fixed-folder MSIs registered only their App Paths entry.
var prior = Session.Property("ETD_PREVIOUS_FOLDER") ||
    (Session.Property("ProgramFiles64Folder") + "Easytier++\\");
Session.Property("EtdPrior") = Session.Property("WIX_UPGRADE_DETECTED") &&
    prior.toLowerCase() == folder.toLowerCase() ? "1" : "";
