#!/usr/bin/env python3
"""Smoke-check the reference apps on a running server: list every model, run every report, read /meta.

    SOTUN_SERVER=http://127.0.0.1:8700 SOTUN_TOKEN=stn_... SOTUN_TENANT=demo python3 tools/smoke_apps.py
Prints one line per model / report; exits non-zero when a call fails or a seeded model is empty.
"""
import glob, json, os, sys, urllib.request
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import seed_apps as s

ROOT = s.ROOT
bad = 0
for app in ("crm", "accounting", "portal"):
    models = sorted(os.path.basename(p)[:-5] for p in glob.glob(f"{ROOT}/{app}/models/*.yaml"))
    reports = sorted(os.path.basename(p)[:-5] for p in glob.glob(f"{ROOT}/{app}/reports/*.yaml"))
    for m in models:
        st, out = s.call(f"{app}.{m}.list", {"limit": 200})
        n = len(out.get("items", [])) if st == 200 else -1
        flag = "ok" if n > 0 else "FAIL"
        bad += flag != "ok"
        print(f"{flag:4} {app}.{m}.list -> {n} rows")
    for r in reports:
        st, out = s.call(f"{app}.report.{r}", {})
        flag = "ok" if st == 200 else "FAIL"
        bad += flag != "ok"
        print(f"{flag:4} {app}.report.{r} -> {len(out.get('rows', []))} rows" if st == 200 else f"FAIL {app}.report.{r} {st} {out}")
req = urllib.request.Request(f"{s.SERVER}/api/v1/t/{s.TENANT}/meta", headers={"Authorization": f"Bearer {s.TOKEN}"})
meta = json.load(urllib.request.urlopen(req, timeout=30))
for a in meta["apps"]:
    views = a.get("views", {})
    print(f"meta {a['app']} {a['version']}: {len(a['models'])} models, {len(views)} views")
sys.exit(1 if bad else 0)
