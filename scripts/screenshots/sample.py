"""Beispieldaten fuer die Screenshots. Mods nur unter G:\\ (subst auf publish\\shotdata im Projekt)."""
import json
import os

T = "5a3e0c1b9d7f40000000000000000001"
E = "5a3e0c1b9d7f40000000000000000002"
C = "5a3e0c1b9d7f40000000000000000003"
root = r"G:\ReforgerMods"
mods = [
    ("Beispiel Ausrüstung", "3.0.2", "2.9.8"), ("Beispiel Fahrzeuge", "1.4.0", None), ("Beispiel Karte Nord", "2.1.3", None),
    ("Beispiel Funk", "1.2.0", "1.2.0"), ("Beispiel Karte Süd", "1.8.1", "1.8.1"), ("Beispiel Medizin", "0.9.4", "0.9.4"),
    ("Beispiel Sanitäter", "1.1.0", "1.1.0"), ("Beispiel Uniformen", "4.2.0", "4.2.0"), ("Beispiel Waffen", "2.6.5", "2.6.5"),
    ("Beispiel Wetter", "1.0.7", "1.0.7"),
]
entries = []
for i, (name, need, local) in enumerate(mods):
    mod_id = "5A3E0C1B9D7F%04X" % (0x6000 + i)
    entries.append({"Id": mod_id, "Name": name, "Version": need})
    if local:
        folder = os.path.join(root, "addons", name.replace(" ", "") + "_" + mod_id)
        os.makedirs(folder, exist_ok=True)
        meta = {"meta": {"id": mod_id, "name": name, "versions": [{"version": local, "package": {"totalSize": 5, "files": [
            {"isCorrupted": False, "isDownloaded": True, "size": 5, "name": "data.pak"}]}}], "selectedRev": 0}}
        open(os.path.join(folder, "meta"), "w", encoding="utf-8").write(json.dumps(meta, ensure_ascii=False))
        open(os.path.join(folder, "data.pak"), "w").write("12345")

lists = os.path.join(os.environ["LOCALAPPDATA"], "ReforgerModSync", "modlists")
for name in os.listdir(lists):
    os.remove(os.path.join(lists, name))
at = "2026-12-04T18:00:00.0000000+01:00"
json.dump({"FetchedAt": at, "Mods": entries}, open(os.path.join(lists, T + ".json"), "w", encoding="utf-8"), ensure_ascii=False)
event = [e for e in entries if e["Name"] in ("Beispiel Funk", "Beispiel Medizin", "Beispiel Waffen", "Beispiel Wetter")]
json.dump({"FetchedAt": at, "Mods": event}, open(os.path.join(lists, E + ".json"), "w", encoding="utf-8"), ensure_ascii=False)

settings = {
    "profiles": [
        {"id": T, "name": "Training", "serverAddress": "arma.example.de:2001", "downloadDir": root},
        {"id": E, "name": "Event-Server", "serverAddress": "203.0.113.20:2302", "downloadDir": root},
        {"id": C, "name": "Community Server", "serverAddress": "gameserver.example.com:2001",
         "armm": {"baseUrl": "https://armm.example.com", "modsetId": 42, "exportPath": "/api/sync/modsets/42/export"}},
    ],
    "selectedProfileId": T, "reforgerExe": None,
    "client": {"width": 640, "height": 360, "maxFps": 15, "hideWindow": True},
    "timeouts": {"totalMinutes": 120, "idleMinutes": 10}, "cleanupApprovedFolders": [],
}
json.dump(settings, open(os.path.join(os.environ["APPDATA"], "ReforgerModSync", "settings.json"), "w", encoding="utf-8"), indent=2)
print("ok")
