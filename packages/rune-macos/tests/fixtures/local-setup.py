"""Private-pipe fault fixture. Policy parity is tested against the real Node host separately."""
import json
import os
import sys

state = {
    "revision": "fixture:1", "profile": None,
    "onboarding": {"version": 2, "outcome": "incomplete", "lastSatisfiedStep": "none",
                   "profileReady": False, "providerReady": False},
    "availableProviders": [{"id": "fixture", "modelCount": 1}],
}
count = 1


def send(value):
    print(json.dumps(value), flush=True)


send({"type": "ready", "protocolVersion": 1,
      "credential": "fixture-credential-with-at-least-32-bytes",
      "connection": {"endpoint": "https://127.0.0.1:49320/api/aiden/v1", "instanceId": "fixture",
                     "deviceId": "device_fixture", "displayName": "This Mac",
                     "serverSpkiSha256": "sha256/fixture",
                     "trust": {"mode": "private-ca", "caCertificateDerBase64": "fixture"},
                     "capabilities": []}})
for line in sys.stdin:
    request = json.loads(line)
    method, params = request["method"], request["params"]
    with open(os.path.join(os.path.dirname(__file__), "calls.jsonl"), "a") as audit:
        audit.write(json.dumps({"method": method}) + "\n")
    reply = {"type": "response", "id": request["id"]}
    if method == "onboarding.saveProfile":
        state["profile"] = {"name": "Saved name"}
        state["onboarding"].update(profileReady=True, lastSatisfiedStep="profile")
        count += 1
        state["revision"] = "fixture:" + str(count)
        if params["name"] == "Fail after save":
            reply["error"] = {"code": "request_failed", "message": "Synthetic partial save"}
        else:
            reply["result"] = state
    elif method == "onboarding.setStep":
        state["onboarding"].update(providerReady=True, selectedProviderId="fixture", lastSatisfiedStep="provider")
        count += 1
        state["revision"] = "fixture:" + str(count)
        reply["result"] = state
    elif method == "onboarding.finish":
        state["onboarding"].update(outcome=params["outcome"], lastSatisfiedStep="tour")
        count += 1
        state["revision"] = "fixture:" + str(count)
        reply["result"] = state
    elif method == "onboarding.get":
        reply["result"] = state
    elif method == "auth.cancel":
        # Acknowledgment precedes provider cleanup and its terminal auth event.
        reply["result"] = {"cancelled": True}
    else:
        reply["result"] = {}
    send(reply)
    if method == "auth.start":
        send({"type": "auth", "channel": "providers:auth:prompt", "value": {
            "flowId": params["flowId"], "providerId": params["providerId"],
            "promptId": "prompt_fixture", "message": "Synthetic key", "type": "secret"}})
    if method == "shutdown":
        break
