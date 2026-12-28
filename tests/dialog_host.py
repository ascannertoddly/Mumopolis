#!/usr/bin/env python3
"""A host for the dialog check of a joined client: makes a group, writes an
invite, lets whoever asks in, and keeps chatting so that events arrive while
dialogs are open.

Usage: tests/dialog_host.py <mumo-agent> <mumble-server> <data dir> <invite file>
"""

import json
import os
import subprocess
import sys
import threading
import time


def main():
    agent_path, server, data, invite_file = sys.argv[1:5]
    agent = subprocess.Popen(
        [agent_path, "--data", data, "--server", server, "--local-only"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
    lock = threading.Lock()

    def send(cmd, **fields):
        with lock:
            agent.stdin.write(json.dumps({"cmd": cmd, **fields}) + "\n")
            agent.stdin.flush()

    def chat():
        while True:
            time.sleep(2)
            send("chat", channel=0, text="still here")

    send("create_group", group_name="Check", my_name="Host")
    send("invite")
    threading.Thread(target=chat, daemon=True).start()
    for line in agent.stdout:
        event = json.loads(line)
        # Names only: payloads hold the invite and chat.
        if event["event"] != "chat":
            print(event["event"], flush=True)
        if event["event"] == "invite":
            with open(invite_file + ".new", "w") as f:
                f.write(event["link"])
            os.replace(invite_file + ".new", invite_file)
        if event["event"] == "pending":
            for person in event["people"]:
                send("approve", device=person["device"])


if __name__ == "__main__":
    main()
