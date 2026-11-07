"""One bounded diagnostic experiment; never a canonical gate retry."""
import hashlib
import json
import os
from pathlib import Path
import re
import selectors
import shutil
import signal
import subprocess
import sys
import tempfile
import time

NAMES = [
    'insight keys use authenticated file encryption and separate provider names',
    'CLI speech uses an isolated worker and rejects uninstalled models without downloading',
    'daemon chat generation persists context and denies revoked workspace authority',
    'a daemon turn that fails before its session opens still stops the MCP servers it started',
    'portable chat import persists user-only conversations and never changes its source',
    'portable chat import keeps assistant attachments through a CLI export round trip',
    'desktop v4 import reads through the repository port into an independent CLI journal',
    'Remote HTTPS serves private workspaces, persists turns once, replays SSE and revokes devices',
]
SELF = Path(__file__).resolve()

def anchor(status_fd, command):
    # Remain an unreaped group leader until the supervisor kills the owned group.
    # A caught handler becomes default on exec, so the test receives SIGTERM normally.
    signal.signal(signal.SIGTERM, lambda *_: None)
    try:
        child = subprocess.Popen(command, stdin=subprocess.DEVNULL)
        result = {'exit': child.wait()}
    except Exception as error:
        result = {'exit': None, 'anchorError': type(error).__name__}
    os.write(status_fd, (json.dumps(result)+'\n').encode())
    os.close(status_fd)
    while True:
        signal.pause()

def run_worker(command, cwd, env, seconds):
    read_fd, write_fd = os.pipe()
    child = subprocess.Popen([sys.executable, str(SELF), '--anchor', str(write_fd), json.dumps(command)],
                             cwd=cwd, env=env, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, pass_fds=(write_fd,), start_new_session=True)
    os.close(write_fd)
    watcher = selectors.DefaultSelector()
    watcher.register(child.stdout, selectors.EVENT_READ, 'stdout')
    watcher.register(child.stderr, selectors.EVENT_READ, 'stderr')
    watcher.register(read_fd, selectors.EVENT_READ, 'status')
    buffers = {'stdout': bytearray(), 'stderr': bytearray(), 'status': bytearray()}
    result = {'exit': None, 'timedOut': False, 'outputBudgetExceeded': False, 'cleanupError': False}
    deadline = time.monotonic()+seconds
    def collect(wait):
        for key, _ in watcher.select(max(0, wait)):
            data = os.read(key.fd, 65536)
            if not data:
                watcher.unregister(key.fileobj)
                continue
            maximum = 1024 if key.data == 'status' else 1048576
            if len(buffers[key.data])+len(data) > maximum:
                result['outputBudgetExceeded'] = True
            else:
                buffers[key.data].extend(data)
    try:
        while b'\n' not in buffers['status'] and not result['outputBudgetExceeded']:
            if time.monotonic() >= deadline:
                result['timedOut'] = True
                break
            collect(min(.1, deadline-time.monotonic()))
        if b'\n' in buffers['status']:
            result.update(json.loads(bytes(buffers['status']).split(b'\n')[0]))
    finally:
        # Never poll/reap the anchor before group termination. Its PID cannot be reused.
        cleanup_deadline = time.monotonic()+5
        if result['timedOut'] or result['outputBudgetExceeded']:
            try:
                os.killpg(child.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            grace_end = cleanup_deadline-1
            while time.monotonic() < grace_end:
                collect(min(.1, grace_end-time.monotonic()))
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        while watcher.get_map() and time.monotonic() < cleanup_deadline:
            collect(min(.05, cleanup_deadline-time.monotonic()))
        try:
            child.wait(timeout=max(0, cleanup_deadline-time.monotonic()))
        except subprocess.TimeoutExpired:
            result['cleanupError'] = True
        if watcher.get_map():
            result['cleanupError'] = True
        watcher.close()
        child.stdout.close()
        child.stderr.close()
        os.close(read_fd)
    return result, bytes(buffers['stdout']), bytes(buffers['stderr'])

def main():
    if len(sys.argv) != 3 or sys.argv[1] != '--node' or not Path(sys.argv[2]).is_absolute():
        sys.exit('Usage: python3 tls-prefix-experiment.py --node /absolute/pinned/node')
    node = sys.argv[2]
    if subprocess.check_output([node, '--version'], text=True).strip() != 'v22.23.4':
        sys.exit('Requires Node 22.23.4')
    pkg = SELF.parents[2]
    base = pkg/'build/tls-context'
    base.mkdir(mode=0o700, parents=True, exist_ok=True)
    evidence = Path(tempfile.mkdtemp(prefix='experiment-', dir=base))
    os.chmod(evidence, 0o700)
    pattern = '^('+'|'.join(re.escape(name) for name in NAMES)+')$'
    receipt = {'experiment': 'prior context plus original speech native worker', 'maxWorkers': 30, 'outerSeconds': 300, 'workerSeconds': 60, 'cleanupSeconds': 5,
               'requestMillisecondsUnchanged': 15000, 'selection': NAMES, 'workers': [],
               'stopReason': 'running', 'rootsRemoved': True, 'rawChildLogsRetained': False,
               'source': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=pkg, text=True).strip(),
               'hashes': {str(p.relative_to(pkg)): hashlib.sha256(p.read_bytes()).hexdigest() for p in
                          [SELF, pkg/'tests/parity.test.mjs', pkg/'tests/fixtures/question-tls-observer.mjs',
                           pkg/'dist/parity-test-api.js', pkg/'dist/app/cli.js']}}
    def persist():
        p = evidence/'receipt.tmp'
        p.write_text(json.dumps(receipt, indent=2)+'\n')
        os.chmod(p, 0o600)
        p.replace(evidence/'receipt.json')
    start = time.monotonic()
    persist()
    for ordinal in range(1, 31):
        remaining = 300-(time.monotonic()-start)
        if remaining <= 0:
            receipt['stopReason'] = 'outer budget exhausted'
            break
        root = Path(tempfile.mkdtemp(prefix='rune-tls-prefix-')).resolve()
        home, tmp = root/'home', root/'tmp'
        home.mkdir(mode=0o700)
        tmp.mkdir(mode=0o700)
        env = {k: os.environ[k] for k in ['PATH', 'LANG', 'LC_ALL', 'TZ'] if k in os.environ}
        env.update(HOME=str(home), TMPDIR=str(tmp), XDG_CONFIG_HOME=str(home/'config'), XDG_CACHE_HOME=str(home/'cache'),
                   PI_OFFLINE='1', PI_TELEMETRY='0', AIDEN_ANALYTICS='0', DO_NOT_TRACK='1', AIDEN_CLI_ENTRY=str(pkg/'dist/app/cli.js'))
        old = set((pkg/'build/question-tls-failures').glob('request-*'))
        row = {'ordinal': ordinal, 'exit': None, 'cases': [], 'errorCodes': [], 'publicCaptures': []}
        try:
            outcome, stdout, _ = run_worker([node, '--test', '--test-name-pattern='+pattern, 'tests/parity.test.mjs'], pkg, env, min(60, remaining))
            row.update(outcome)
            text = stdout.decode('utf-8', errors='replace')
            for status, name in re.findall(r'^(ok|not ok) \d+ - (.+)$', text, re.MULTILINE):
                if name in NAMES:
                    row['cases'].append({'name': name, 'passed': status == 'ok'})
            row['errorCodes'] = re.findall(r"^  code: '([A-Z0-9_]{1,80})'$", text, re.MULTILINE)[:8]
            row['selectionMatched'] = [c['name'] for c in row['cases']] == NAMES
            speech = re.findall(r'^# Synthetic TLS context speech worker: ready=(true|false); terminated=true$', text, re.MULTILINE)
            row['speechNativeWorkerExercised'] = speech == ['true']
            row['allCasesPassed'] = row['selectionMatched'] and all(c['passed'] for c in row['cases']) and row['speechNativeWorkerExercised']
        except Exception as error:
            row['diagnosticError'] = type(error).__name__
        finally:
            try:
                for directory in sorted(set((pkg/'build/question-tls-failures').glob('request-*'))-old):
                    kept = evidence/('worker-'+str(ordinal)+'-'+directory.name)
                    kept.mkdir(mode=0o700)
                    names = []
                    for name in ['request-ca.pem', 'request-peer-chain.pem', 'disk-ca.pem', 'disk-leaf.pem', 'failure.json']:
                        source = directory/name
                        limit = 393216 if name == 'request-peer-chain.pem' else 65536
                        if source.is_file() and not source.is_symlink() and source.stat().st_size <= limit:
                            data = source.read_bytes()
                            if len(data) <= limit:
                                destination = kept/name
                                destination.write_bytes(data)
                                os.chmod(destination, 0o600)
                                names.append(name)
                    row['publicCaptures'].append({'directory': kept.name, 'files': names})
            except Exception as error:
                row['captureError'] = type(error).__name__
            try:
                shutil.rmtree(root)
            except Exception as error:
                row['cleanupError'] = type(error).__name__
            receipt['rootsRemoved'] = receipt['rootsRemoved'] and not root.exists()
        row['elapsedSeconds'] = time.monotonic()-start
        receipt['workers'].append(row)
        persist()
        print('TLS prefix worker '+str(ordinal)+': '+('passed' if row.get('allCasesPassed') and row['exit'] == 0 else 'stopped'), flush=True)
        if row['exit'] != 0 or not row.get('allCasesPassed') or any(row.get(k) for k in ['outputBudgetExceeded', 'timedOut', 'diagnosticError', 'captureError', 'cleanupError']):
            receipt['stopReason'] = 'first worker failure or diagnostic budget'
            break
    else:
        receipt['stopReason'] = 'no reproduction in 30 fresh workers'
    if receipt['stopReason'] == 'running':
        receipt['stopReason'] = 'outer budget exhausted'
    receipt['elapsedSeconds'] = time.monotonic()-start
    persist()
    print('Public diagnostic receipt: '+str(evidence), flush=True)
    sys.exit(0 if receipt['stopReason'] == 'no reproduction in 30 fresh workers' else 1)

if __name__ == '__main__':
    if len(sys.argv) == 4 and sys.argv[1] == '--anchor':
        anchor(int(sys.argv[2]), json.loads(sys.argv[3]))
    else:
        main()
