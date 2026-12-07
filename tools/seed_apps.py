#!/usr/bin/env python3
"""Seed the reference apps (crm, accounting, portal) through the public REST door.

    SOTUN_SERVER=http://127.0.0.1:8700 SOTUN_TOKEN=stn_... SOTUN_TENANT=demo \
        python3 tools/seed_apps.py [app ...]

Reads apps/<app>/seed/NN_*.json in file order. Two file kinds:
  {"model": "company", "key": "name", "rows": [ {...} ]}
      imports rows with `<app>.<model>.import` (mode upsert on `key`; a model without a unique
      key, "key": null, is skipped when it already has rows, so a second run changes nothing).
  {"transitions_for": "lead", "key": "name", "steps": [ {"key": "Acme", "do": "qualify", "input": {..}} ]}
      runs the workflow transition `<app>.<model>.<do>` on the record found by `key`
      (or by `where: {field: value}`); a transition already applied is reported and skipped.
Inside any value, "@model:key" is replaced by the id of the record of that model whose key
column equals `key` (the key column is the one named in that model's seed file).
Only the standard library is used; the token is read from the environment, never written down.
"""
import json, os, sys, urllib.request, urllib.error

SERVER = os.environ.get("SOTUN_SERVER", "http://127.0.0.1:8700").rstrip("/")
TOKEN = os.environ.get("SOTUN_TOKEN", "")
TENANT = os.environ.get("SOTUN_TENANT", "demo")
ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "apps")


def call(cap, body):
    req = urllib.request.Request(
        f"{SERVER}/api/v1/t/{TENANT}/cap/{cap}",
        data=json.dumps(body).encode(),
        headers={"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=60) as r:
            return r.status, json.loads(r.read() or b"{}")
    except urllib.error.HTTPError as e:
        try:
            return e.code, json.loads(e.read())
        except Exception:
            return e.code, {}


def list_all(app, model, flt=None):
    items, cursor = [], None
    while True:
        body = {"limit": 200}
        if flt:
            body["filter"] = flt
        if cursor:
            body["cursor"] = cursor
        st, out = call(f"{app}.{model}.list", body)
        if st != 200:
            sys.exit(f"list {app}.{model} failed: {st} {out}")
        items += out["items"]
        cursor = out.get("next_cursor")
        if not cursor:
            return items


class Seeder:
    def __init__(self, app):
        self.app = app
        self.ids = {}  # model -> {key value: id}
        self.keys = {}  # model -> key column

    def resolve(self, v):
        if isinstance(v, str) and v.startswith("@") and ":" in v:
            model, key = v[1:].split(":", 1)
            if model not in self.ids:
                self.load(model)
            try:
                return self.ids[model][key]
            except KeyError:
                sys.exit(f"unresolved reference {v}")
        if isinstance(v, dict):
            return {k: self.resolve(x) for k, x in v.items()}
        if isinstance(v, list):
            return [self.resolve(x) for x in v]
        return v

    def load(self, model, key=None):
        key = key or self.keys.get(model)
        if not key:
            sys.exit(f"model {model} has no key column known for references")
        self.keys[model] = key
        self.ids[model] = {str(r[key]): r["id"] for r in list_all(self.app, model)}

    def create_rows(self, model, rows):
        if list_all(self.app, model):
            print(f"  {model}: already has rows, skipped")
            return
        st, out = call(f"{self.app}.{model}.import", {"format": "json", "data": rows})
        if st != 200 or out.get("failed"):
            sys.exit(f"import {self.app}.{model}: {st} {json.dumps(out)[:900]}")
        print(f"  {model}: {out.get('created', 0)} created")

    def import_file(self, doc):
        model, key = doc["model"], doc.get("key")
        selfref = f"@{model}:"
        if key and any(isinstance(v, str) and v.startswith(selfref) for r in doc["rows"] for v in r.values()):
            # self-referencing rows (a parent account): first pass without those fields, then the full rows
            self.keys[model] = key
            first = [{k: v for k, v in r.items() if not (isinstance(v, str) and v.startswith(selfref))}
                     for r in doc["rows"]]
            st, out = call(f"{self.app}.{model}.import",
                           {"format": "json", "data": self.resolve(first), "mode": "upsert", "key": key})
            if st != 200 or out.get("failed"):
                sys.exit(f"import {self.app}.{model}: {st} {json.dumps(out)[:900]}")
            self.load(model, key)
        rows = self.resolve(doc["rows"])
        if key:
            self.keys[model] = key
            st, out = call(f"{self.app}.{model}.import",
                           {"format": "json", "data": rows, "mode": "upsert", "key": key})
            if st == 422 and any(e.get("code") == "import.bad_key" for e in out.get("errors", [])):
                self.create_rows(model, rows)  # `key` is not unique: seed once, then skip
            elif st != 200 or out.get("failed"):
                sys.exit(f"import {self.app}.{model}: {st} {json.dumps(out)[:900]}")
            else:
                print(f"  {model}: {out.get('created', 0)} created, {out.get('updated', 0)} updated")
            self.load(model, key)
        else:
            self.create_rows(model, rows)

    def transitions(self, doc):
        model, key = doc["transitions_for"], doc.get("key")
        if key:
            self.keys[model] = key
        done = skipped = 0
        for s in doc["steps"]:
            if "where" in s:
                w = self.resolve(s["where"])
                flt = {"and": [{"field": f, "op": "eq", "value": x} for f, x in w.items()]}
                recs = list_all(self.app, model, flt)
            else:
                recs = list_all(self.app, model, {"field": key, "op": "eq", "value": s["key"]})
            if len(recs) != 1:
                sys.exit(f"{model} {s.get('key') or s.get('where')}: expected 1 record, found {len(recs)}")
            body = {"id": recs[0]["id"], "version": recs[0]["version"]}
            if s.get("input"):
                body["fields"] = self.resolve(s["input"])
            st, out = call(f"{self.app}.{model}.{s['do']}", body)
            if st == 200:
                done += 1
            elif out.get("code") in ("workflow.invalid_transition", "workflow.final_state"):
                skipped += 1
            else:
                sys.exit(f"{model}.{s['do']} {s.get('key') or s.get('where')}: {st} {json.dumps(out)[:600]}")
        print(f"  {model} transitions: {done} applied, {skipped} already applied")

    def run(self):
        d = os.path.join(ROOT, self.app, "seed")
        for fn in sorted(os.listdir(d)):
            if not fn.endswith(".json"):
                continue
            with open(os.path.join(d, fn), encoding="utf-8") as f:
                doc = json.load(f)
            print(f"{self.app}/{fn}")
            if "transitions_for" in doc:
                self.transitions(doc)
            else:
                self.import_file(doc)


if __name__ == "__main__":
    if not TOKEN:
        sys.exit("set SOTUN_TOKEN (an stn_ API token for the tenant)")
    apps = sys.argv[1:] or ["crm", "accounting", "portal"]
    for a in apps:
        Seeder(a).run()
    print("seed done")
