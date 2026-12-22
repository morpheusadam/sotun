#!/usr/bin/env bash
# Smoke for sotun-llm against a local mock OpenAI-compatible server (no real API, no real keys).
#   tools/smoke/llm.sh        (build is taken under /tmp/kaveh-build.lock; override with SOTUN_BUILD_LOCK)
set -euo pipefail
cd "$(dirname "$0")/../.."
export PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"
LOCK=${SOTUN_BUILD_LOCK:-/tmp/kaveh-build.lock}
flock "$LOCK" cargo build -q -p sotun-llm -j4
BIN=$PWD/target/debug/sotun-llm
FIX=$PWD/crates/sotun-llm/tests/fixtures/llm
W=$(mktemp -d)
PIDS=()
cleanup() { for p in "${PIDS[@]:-}"; do kill "$p" 2>/dev/null || true; done; rm -rf "$W"; }
trap cleanup EXIT
pass=0; fail=0
ok()  { pass=$((pass+1)); echo "PASS $1"; }
bad() { fail=$((fail+1)); echo "FAIL $1"; }
port() { python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])'; }

# --- mock provider: key "good" works, anything else is 401. Always answers like food_parse.
cat >"$W/mock.py" <<'PY'
import json, sys
from http.server import BaseHTTPRequestHandler, HTTPServer
class H(BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def do_POST(self):
        self.rfile.read(int(self.headers.get("content-length", 0)))
        prov = self.path.split("/")[1]
        open(sys.argv[2], "a").write(prov + "\n")
        if self.headers.get("authorization") != "Bearer good":
            self.send_response(401); self.end_headers(); return
        body = json.dumps({"choices": [{"message": {"content": json.dumps(
            {"items": [{"food_id": "f12", "quantity": 2, "unit": "x", "confidence": 0.9}]})}}],
            "usage": {"prompt_tokens": 20, "completion_tokens": 9}}).encode()
        self.send_response(200); self.send_header("content-type", "application/json"); self.end_headers(); self.wfile.write(body)
HTTPServer(("127.0.0.1", int(sys.argv[1])), H).serve_forever()
PY
MP=$(port); : >"$W/hits"
python3 "$W/mock.py" "$MP" "$W/hits" & PIDS+=($!)
sleep 0.5

serve() { # serve <data-dir> [ENV=VAL...]; sets $URL and $SPID
  local data=$1; shift
  local p; p=$(port); URL=http://127.0.0.1:$p
  env SOTUN_LLM_PROVIDERS=groq,openrouter GROQ_BASE_URL=http://127.0.0.1:$MP/groq/v1 \
      OPENROUTER_BASE_URL=http://127.0.0.1:$MP/openrouter/v1 SOTUN_LLM_DATA="$data" \
      SOTUN_LLM_TIMEOUT_SECS=5 "$@" "$BIN" serve "$FIX" --addr 127.0.0.1:$p >/dev/null &
  SPID=$!; PIDS+=($SPID)
  for _ in $(seq 50); do curl -s -o /dev/null "$URL/llm" && return; sleep 0.1; done
  echo "server did not start"; exit 1
}
stop() { kill "$SPID" 2>/dev/null || true; wait "$SPID" 2>/dev/null || true; }
post() { # post <n>  -> body in $W/out, status in $CODE
  CODE=$(curl -s -o "$W/out" -w '%{http_code}' -X POST "$URL/llm/food_parse" -H 'content-type: application/json' \
    -d "{\"input\":{\"text\":\"دو تا تخم مرغ ۲ عدد $1\",\"foods\":[{\"id\":\"f12\",\"name\":\"تخم مرغ\"}]}}")
}
jq_() { python3 -c 'import json,sys;d=json.load(open(sys.argv[1]));print(eval(sys.argv[2]))' "$W/out" "$1"; }

# 1. schema-valid output from the first provider
serve "$W/d1" GROQ_API_KEY=good OPENROUTER_API_KEY=good
post 1
[ "$CODE" = 200 ] && [ "$(jq_ 'd["source"]')" = llm ] && [ "$(jq_ 'd["provider"]')" = groq ] \
  && [ "$(jq_ 'd["output"]["items"][0]["food_id"]')" = f12 ] && ok "schema-valid output (groq)" || bad "schema-valid output"
# 2. repeat -> cache hit, no new provider call
H0=$(wc -l <"$W/hits"); post 1
[ "$(jq_ 'd["source"]')" = cache ] && [ "$(wc -l <"$W/hits")" = "$H0" ] && ok "repeat -> cache hit" || bad "cache hit"
# kill switch via file: fallback, still 200
touch "$W/d1/KILL"; post 77
[ "$CODE" = 200 ] && [ "$(jq_ 'd["reason"]')" = disabled ] && ok "kill switch -> fallback 200" || bad "kill switch"
stop

# 3. key removed -> next provider
serve "$W/d2" OPENROUTER_API_KEY=good
post 2
[ "$(jq_ 'd["source"]')" = llm ] && [ "$(jq_ 'd["provider"]')" = openrouter ] && ok "key removed -> next provider" || bad "next provider"
stop

# 4. bad keys everywhere -> fallback with HTTP 200
serve "$W/d3" GROQ_API_KEY=bad OPENROUTER_API_KEY=bad
post 3
[ "$CODE" = 200 ] && [ "$(jq_ 'd["source"]')" = fallback ] && [ "$(jq_ 'd["output"]')" = "{'items': []}" ] \
  && ok "bad keys -> fallback, HTTP 200" || bad "fallback"
stop

# 5. sensitive binding fails the check
mkdir "$W/sens"; cp "$FIX"/*.yaml "$W/sens/"; cp "$FIX/bad_sensitive.yaml.txt" "$W/sens/bad_sensitive.yaml"
if "$BIN" check "$W/sens" --sensitive profile.injury_notes >"$W/chk" 2>&1; then bad "sensitive binding passed the check"
else grep -q sensitive "$W/chk" && ok "sensitive binding fails the check" || bad "check error text"; fi
"$BIN" check "$FIX" >/dev/null 2>&1 && ok "clean tasks pass the check" || bad "clean check"

# 6. payload log has no PII, no keys
serve "$W/d6" GROQ_API_KEY=good SOTUN_LLM_SENT_LOG=1
curl -s -o "$W/out" -X POST "$URL/llm/food_parse" -H 'content-type: application/json' \
  -d '{"input":{"text":"x 6","foods":[],"email":"pii-marker@example.com","name":"PIIMARKER"}}'
post 6
stop
if [ -s "$W/d6/sent.jsonl" ] && ! grep -qiE 'pii-marker|PIIMARKER|good|authorization|bearer' "$W/d6/sent.jsonl" \
   && ! grep -qiE 'pii-marker|PIIMARKER|good' "$W/d6/usage.jsonl"; then ok "payload log has no PII or keys"; else bad "payload log"; fi
# usage rows hold no text
! grep -q 'تخم' "$W/d6/usage.jsonl" && grep -q '"provider":"groq"' "$W/d6/usage.jsonl" && ok "usage rows: no text" || bad "usage rows"

echo "smoke: $pass passed, $fail failed"
[ "$fail" = 0 ]
