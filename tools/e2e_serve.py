import json, os, sys, time, urllib.request, urllib.error
S = "http://127.0.0.1:8701"
res = []
def req(method, path, body=None, tok=None, raw=False):
    h = {"Content-Type": "application/json"}
    if tok: h["Authorization"] = "Bearer " + tok
    r = urllib.request.Request(S + path, data=(json.dumps(body).encode() if body is not None else None), headers=h, method=method)
    try:
        with urllib.request.urlopen(r, timeout=60) as x:
            b = x.read(); return x.status, (b if raw else (json.loads(b) if b else {}))
    except urllib.error.HTTPError as e:
        b = e.read()
        try: return e.code, json.loads(b)
        except Exception: return e.code, {}
def chk(name, cond, info=""):
    res.append(bool(cond)); print(("PASS " if cond else "FAIL ") + name + ("" if cond else " " + str(info)[:200]))
sfx = str(int(time.time()))
em = f"e2e{sfx}@example.com"; pw = "a long passphrase " + sfx
chk("healthz", req("GET", "/healthz")[0] == 200)
st, o = req("POST", "/api/v1/auth/signup", {"email": em, "password": pw, "display_name": "E2E"}); chk("signup", st in (200, 201), (st, o))
st, o = req("POST", "/api/v1/auth/login", {"email": em, "password": pw}); chk("login", st == 200 and "token" in o, (st, o)); T = o.get("token")
slug = "e2e" + sfx
st, o = req("POST", "/api/v1/tenants", {"slug": slug, "name": "E2E"}, T)
for _ in range(20):
    if st == 503: time.sleep(1); st, o = req("POST", "/api/v1/tenants", {"slug": slug, "name": "E2E"}, T)
    else: break
chk("create workspace", st in (200, 201), (st, o))
st, o = req("GET", f"/api/v1/t/{slug}/meta", None, T); chk("meta", st == 200, st)
st, o = req("POST", "/api/v1/auth/tokens", {"name": "e2e", "expires_in_days": 1}, T); chk("api token", st in (200, 201) and "token" in o, (st, o))
K = o.get("token", T)
env = dict(os.environ, SOTUN_SERVER=S, SOTUN_TOKEN=T, SOTUN_TENANT=slug)
import subprocess
for app in ("crm", "accounting"):
    p = subprocess.run(["python3", "tools/seed_apps.py", app], env=env, capture_output=True, text=True)
    chk("seed " + app, p.returncode == 0, p.stdout[-200:] + p.stderr[-200:])
# CRM CRUD over REST
st, o = req("POST", f"/api/v1/t/{slug}/crm/company", {"name": "E2E Co " + sfx, "industry": "software"}, K); chk("crm create", st in (200, 201), (st, o)); cid = o.get("id")
st, o = req("GET", f"/api/v1/t/{slug}/crm/company/{cid}", None, K); chk("crm get", st == 200 and o.get("name", "").startswith("E2E Co"), (st, o)); etag = o.get("version") or o.get("etag")
st, o = req("GET", f"/api/v1/t/{slug}/crm/company?limit=5", None, K); chk("crm list", st == 200 and len(o.get("items", [])) > 0, st)
st, o = req("POST", f"/api/v1/t/{slug}/crm/company", {"name": "E2E Co " + sfx}, K); chk("crm duplicate 409", st == 409, (st, o))
st, o = req("POST", f"/api/v1/t/{slug}/crm/company", {"industry": "software"}, K); chk("crm missing required 422", st == 422, (st, o))
# accounting via cap
def cap(c, b): return req("POST", f"/api/v1/t/{slug}/cap/{c}", b, K)
st, o = cap("accounting.journal.list", {"limit": 5}); jid = o["items"][0]["id"]
st, o = cap("accounting.account.list", {"limit": 5, "filter": {"is_group": False}}); accs = [a["id"] for a in o.get("items", [])]
chk("accounts", len(accs) >= 2, (st, o))
def entry(num, debit, credit):
    st, e = cap("accounting.journal_entry.create", {"fields":{"number": num, "journal": jid, "entry_date": "2027-02-01", "total_debit": debit, "total_credit": credit}})
    return st, e
st, e = entry("E2E-" + sfx + "-A", "100.00", "100.00"); chk("balanced entry accepted", st in (200, 201), (st, e)); eid = e.get("id")
for n, (a, d, c) in enumerate([(accs[0], "100.00", "0.00"), (accs[1], "0.00", "100.00")], 1):
    st, l = cap("accounting.journal_line.create", {"fields":{"entry": eid, "line_no": n, "entry_date": "2027-02-01", "account": a, "debit": d, "credit": c}})
    chk(f"line {n}", st in (200, 201), (st, l))
st, l = cap("accounting.journal_line.create", {"fields":{"entry": eid, "line_no": 3, "entry_date": "2027-02-01", "account": accs[0], "debit": "5.00", "credit": "5.00"}}); chk("line both sides 422", st == 422, (st, l))
st, l = cap("accounting.journal_line.create", {"fields":{"entry": eid, "line_no": 1, "entry_date": "2027-02-01", "account": accs[0], "debit": "1.00", "credit": "0.00"}}); chk("duplicate line_no 409", st == 409, (st, l))
st, e2 = entry("E2E-" + sfx + "-B", "100.00", "90.00"); chk("unbalanced entry 422", st == 422, (st, e2))
st, g = req("GET", f"/api/v1/t/{slug}/accounting/journal_entry/{eid}", None, K); VER = g.get("version"); st, p = cap("accounting.journal_entry.post", {"id": eid, "version": VER}); chk("post", st == 200, (st, p))
st, p = cap("accounting.journal_entry.post", {"id": eid, "version": VER}); chk("second post 409", st == 409, (st, p))
# auth / routing cases
chk("no token 401", req("GET", f"/api/v1/t/{slug}/crm/company")[0] == 401)
chk("bad token 401", req("GET", f"/api/v1/t/{slug}/crm/company", None, "stn_bogus")[0] == 401)
chk("unknown model 404", req("GET", f"/api/v1/t/{slug}/crm/nothing", None, K)[0] == 404)
chk("unknown tenant 404/403", req("GET", "/api/v1/t/nope-" + sfx + "/crm/company", None, K)[0] in (403, 404))
chk("wrong method 405", req("PATCH", "/healthz")[0] == 405)
# OpenAPI
st, o = req("GET", "/api/openapi.json"); chk("openapi 3.1", st == 200 and str(o.get("openapi", "")).startswith("3.1"), st); print("  openapi paths:", len(o.get("paths", {})))
# MCP
def mcp(m, params=None, i=1):
    return req("POST", f"/mcp/{slug}", {"jsonrpc": "2.0", "id": i, "method": m, **({"params": params} if params is not None else {})}, K)
st, o = mcp("initialize", {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "e2e", "version": "1"}}); chk("mcp initialize", st == 200 and "result" in o, (st, o))
st, o = mcp("tools/list"); tools = o.get("result", {}).get("tools", []); chk("mcp tools/list", st == 200 and len(tools) > 10, (st, len(tools))); print("  mcp tools:", len(tools))
st, o = mcp("tools/call", {"name": "crm__company__list", "arguments": {"limit": 3}}); chk("mcp tools/call", st == 200 and "result" in o and not o["result"].get("isError"), (st, str(o)[:150]))
st, o = req("POST", f"/mcp/{slug}", {"jsonrpc": "2.0", "id": 9, "method": "tools/list"}); chk("mcp no token rejected", st in (401, 403), st)
print(f"RESULT {sum(res)} of {len(res)}")
sys.exit(0 if all(res) else 1)
