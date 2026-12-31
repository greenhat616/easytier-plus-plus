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
var removing = String(Session.Property("REMOVE")).toUpperCase() == "ALL" ? "1" : "";
// The read-only action checks this claim against HKLM before removal.
// Fixed-folder edpp packages registered only App Paths. A related
// etd package in EasyTier Desktop has no claim on the new directory.
var prior = Session.Property("ETD_PREVIOUS_FOLDER") || Session.Property("ETD_FIXED_FOLDER");
var registered = Session.Property("WIX_UPGRADE_DETECTED") && prior &&
    prior.toLowerCase() == folder.toLowerCase() ? "1" : "";

// Immediate WixQuietExec formats its command again. Keep all PowerShell
// syntax inside -EncodedCommand. Align the UTF-16LE prefix to three-byte
// groups so the packaged Base64 body can follow without internal padding.
function prefix(inspect) {
    var code = "$EtdInspect=" + inspect + ";$EtdPrior='" + registered +
        "';$EtdRemoving='" + removing + "';$EtdTargetHex='" + hex + "';";
    while (code.length % 3) code += " ";
    var alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    var encoded = "";
    for (var i = 0; i < code.length; i += 3) {
        // ASCII input yields the six bytes a, 0, b, 0, c, 0.
        var a = code.charCodeAt(i), b = code.charCodeAt(i+1), c = code.charCodeAt(i+2);
        encoded += alphabet.charAt(a >> 2) + alphabet.charAt((a & 3) << 4) +
            alphabet.charAt(b >> 6) + alphabet.charAt(b & 63) +
            "A" + alphabet.charAt(c >> 4) + alphabet.charAt((c & 15) << 2) + "A";
    }
    return encoded;
}
Session.Property("EtdInspectPrefix") = prefix(1);
Session.Property("EtdValidatePrefix") = prefix(0);
