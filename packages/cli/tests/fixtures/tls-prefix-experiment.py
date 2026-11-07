"""One bounded diagnostic experiment, never a canonical gate retry."""
import hashlib, json, os, re, shutil, signal, subprocess, sys, tempfile, time
from pathlib import Path
NAMES = [
 'insight keys use authenticated file encryption and separate provider names',
 'daemon chat generation persists context and denies revoked workspace authority',
 'a daemon turn that fails before its session opens still stops the MCP servers it started',
 'portable chat import persists user-only conversations and never changes its source',
 'portable chat import keeps assistant attachments through a CLI export round trip',
 'desktop v4 import reads through the repository port into an independent CLI journal',
 'Remote HTTPS serves private workspaces, persists turns once, replays SSE and revokes devices']
if len(sys.argv)!=3 or sys.argv[1]!='--node' or not Path(sys.argv[2]).is_absolute():
 sys.exit('Usage: python3 tls-prefix-experiment.py --node /absolute/pinned/node')
node=sys.argv[2]
if subprocess.check_output([node,'--version'],text=True).strip()!='v22.23.4': sys.exit('Requires Node 22.23.4')
pkg=Path(__file__).resolve().parents[2]
base=pkg/'build/tls-context'; base.mkdir(mode=0o700,parents=True,exist_ok=True)
evidence=Path(tempfile.mkdtemp(prefix='experiment-',dir=base)); os.chmod(evidence,0o700)
pattern='^('+'|'.join(re.escape(name) for name in NAMES)+')$'
receipt={'maxWorkers':30,'outerSeconds':300,'workerSeconds':60,'cleanupSeconds':5,'requestMillisecondsUnchanged':15000,
 'selection':NAMES,'workers':[],'stopReason':'running','rootsRemoved':True,'rawChildLogsRetained':False,
 'source':subprocess.check_output(['git','rev-parse','HEAD'],cwd=pkg,text=True).strip(),
 'hashes':{str(p.relative_to(pkg)):hashlib.sha256(p.read_bytes()).hexdigest() for p in [Path(__file__).resolve(),pkg/'tests/parity.test.mjs',pkg/'tests/fixtures/question-tls-observer.mjs',pkg/'dist/parity-test-api.js',pkg/'dist/app/cli.js']}}
def persist():
 p=evidence/'receipt.tmp'; p.write_text(json.dumps(receipt,indent=2)+'\n'); os.chmod(p,0o600); p.replace(evidence/'receipt.json')
def stop_owned(child):
 if child.poll() is None:
  try: os.killpg(child.pid,signal.SIGTERM)
  except ProcessLookupError: return
  try: child.wait(timeout=5)
  except subprocess.TimeoutExpired:
   os.killpg(child.pid,signal.SIGKILL); child.wait()
start=time.monotonic(); persist()
for ordinal in range(1,31):
 remaining=300-(time.monotonic()-start)
 if remaining<=0: receipt['stopReason']='outer budget exhausted'; break
 root=Path(tempfile.mkdtemp(prefix='rune-tls-prefix-')).resolve(); home=root/'home'; tmp=root/'tmp'
 home.mkdir(mode=0o700); tmp.mkdir(mode=0o700)
 env={k:os.environ[k] for k in ['PATH','LANG','LC_ALL','TZ'] if k in os.environ}
 env.update(HOME=str(home),TMPDIR=str(tmp),XDG_CONFIG_HOME=str(home/'config'),XDG_CACHE_HOME=str(home/'cache'),PI_OFFLINE='1',PI_TELEMETRY='0',AIDEN_ANALYTICS='0',DO_NOT_TRACK='1',AIDEN_CLI_ENTRY=str(pkg/'dist/app/cli.js'))
 old=set((pkg/'build/question-tls-failures').glob('request-*'))
 row={'ordinal':ordinal,'exit':None,'timedOut':False,'cases':[],'errorCodes':[],'publicCaptures':[]}; child=None
 try:
  child=subprocess.Popen([node,'--test','--test-name-pattern='+pattern,'tests/parity.test.mjs'],cwd=pkg,env=env,stdin=subprocess.DEVNULL,stdout=subprocess.PIPE,stderr=subprocess.PIPE,start_new_session=True)
  try: stdout,stderr=child.communicate(timeout=min(60,remaining))
  except subprocess.TimeoutExpired:
   row['timedOut']=True; stop_owned(child); stdout,stderr=child.communicate(timeout=5)
  row['exit']=child.returncode
  if len(stdout)+len(stderr)>2097152: row['outputBudgetExceeded']=True
  text=stdout.decode('utf-8',errors='replace')
  for status,name in re.findall(r'^(ok|not ok) \d+ - (.+)$',text,re.MULTILINE):
   if name in NAMES: row['cases'].append({'name':name,'passed':status=='ok'})
  row['errorCodes']=re.findall(r"^  code: '([A-Z0-9_]{1,80})'$",text,re.MULTILINE)[:8]
  row['selectionMatched']=[c['name'] for c in row['cases']]==NAMES
  row['allCasesPassed']=row['selectionMatched'] and all(c['passed'] for c in row['cases'])
 except Exception as error: row['diagnosticError']=type(error).__name__
 finally:
  if child is not None: stop_owned(child)
  try:
   for directory in sorted(set((pkg/'build/question-tls-failures').glob('request-*'))-old):
    kept=evidence/('worker-'+str(ordinal)+'-'+directory.name); kept.mkdir(mode=0o700); names=[]
    for name in ['request-ca.pem','request-peer-chain.pem','disk-ca.pem','disk-leaf.pem','failure.json']:
     source=directory/name; limit=393216 if name=='request-peer-chain.pem' else 65536
     if source.is_file() and not source.is_symlink() and source.stat().st_size<=limit:
      data=source.read_bytes()
      if len(data)<=limit:
       destination=kept/name; destination.write_bytes(data); os.chmod(destination,0o600); names.append(name)
    row['publicCaptures'].append({'directory':kept.name,'files':names})
  except Exception as error: row['captureError']=type(error).__name__
  try: shutil.rmtree(root)
  except Exception as error: row['cleanupError']=type(error).__name__
  receipt['rootsRemoved']=receipt['rootsRemoved'] and not root.exists()
 row['elapsedSeconds']=time.monotonic()-start; receipt['workers'].append(row); persist()
 print('TLS prefix worker '+str(ordinal)+': '+('passed' if row.get('allCasesPassed') and row['exit']==0 else 'stopped'),flush=True)
 if row['exit']!=0 or not row.get('allCasesPassed') or row.get('outputBudgetExceeded') or row['timedOut'] or row.get('diagnosticError') or row.get('captureError') or row.get('cleanupError'):
  receipt['stopReason']='first worker failure or diagnostic budget'; break
else: receipt['stopReason']='no reproduction in 30 fresh workers'
if receipt['stopReason']=='running': receipt['stopReason']='outer budget exhausted'
receipt['elapsedSeconds']=time.monotonic()-start; persist(); print('Public diagnostic receipt: '+str(evidence),flush=True)
sys.exit(0 if receipt['stopReason']=='no reproduction in 30 fresh workers' else 1)
