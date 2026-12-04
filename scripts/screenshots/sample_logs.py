"""Drei Beispiel-Sitzungen mit erfundenen Logs, nur fuer die Screenshots (Namen so, dass sie die neuesten sind)."""
import os, random
root = os.path.join(os.environ["LOCALAPPDATA"], "ReforgerModSync", "clientlogs")
user = os.environ["USERNAME"]
host = os.environ["COMPUTERNAME"]
random.seed(4)
for sid, lines in [("20261204-190512-114", 900), ("20261204-203047-562", 1500), ("20261204-214533-208", 700)]:
    folder = os.path.join(root, sid)
    os.makedirs(folder, exist_ok=True)
    console = [f"19:05:12.114 ENGINE       : Profile: C:\\Users\\{user}\\Documents\\My Games\\ArmaReforger\\profile",
               "19:05:12.220 ENGINE       : instance(ArmaReforgerScripted), version 1.6.0.78 built 2026-11-12",
               "19:05:13.002 NETWORK      : Connecting to 203.0.113.20:2302 (arma.example.de)",
               "19:05:13.410 NETWORK      : peer 198.51.100.7:2003",
               f"19:05:13.500 ENGINE       : Computer name {host}, 24 logical CPUs"]
    for i in range(lines):
        console.append(f"19:05:{i % 60:02d}.{random.randint(0, 999):03d} RESOURCES   : Loaded addon data {i} from C:\\Users\\{user}\\Documents\\x")
    open(os.path.join(folder, "console.log"), "w", encoding="utf-8").write("\n".join(console))
    open(os.path.join(folder, "error.log"), "w", encoding="utf-8").write("\n".join(f"error {i}: C:\\Users\\{user}\\foo" for i in range(40)))
    open(os.path.join(folder, "script.log"), "w", encoding="utf-8").write("\n".join(f"SCRIPT : [RMS] line {i}" for i in range(200)))
print("ok")
