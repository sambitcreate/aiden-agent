// One scheduled real two-host bind, one strict request. No replacement handshake.
import assert from 'node:assert/strict';
import { createHash, X509Certificate } from 'node:crypto';
import { mkdtempSync, mkdirSync, readFileSync, writeFileSync, rmSync } from 'node:fs';
import { Server as NetServer, createServer } from 'node:net';
import { request } from 'node:https';
import { tmpdir } from 'node:os';
import { join, resolve, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
if (process.argv.length !== 3 || process.argv[2] !== '--run' || process.versions.node !== '22.23.4') throw new Error('Use pinned Node22.23.4 tls-dual-family-proof.mjs --run');
const pkg=resolve(dirname(fileURLToPath(import.meta.url)),'../..');
const root=mkdtempSync(join(tmpdir(),'rune-tls-dual-'));const home=join(root,'home');mkdirSync(home,{mode:0o700});
process.env.HOME=home;process.env.AIDEN_ANALYTICS='0';process.env.DO_NOT_TRACK='1';process.env.PI_OFFLINE='1';process.env.PI_TELEMETRY='0';process.env.AIDEN_CLI_ENTRY=join(pkg,'dist/app/cli.js');
const base=join(pkg,'build/tls-dual-family');mkdirSync(base,{recursive:true,mode:0o700});const kept=mkdtempSync(join(base,'proof-'));
const {observeQuestionTls}=await import('./question-tls-observer.mjs');
const api=await import('../../dist/parity-test-api.js');
const digest=data=>createHash('sha256').update(data).digest('hex');
const result={baseSource:'1e7c940d716bc9d8fb90d06347c1104ebd575743',fixtureSha256:digest(readFileSync(fileURLToPath(import.meta.url))),proof:'LAN preflight then private bind then real LAN wildcard bind',requests:0,stage:'setup',bothReadySamePort:false,ownEndpointReached:false,strictErrorCode:null,publicCapture:null,cleanupErrors:0};
let lan,priv,ls,ps,ld,pd,observation,release=()=>{},originalListen=NetServer.prototype.listen;
const abort=new AbortController();const deadline=setTimeout(()=>{abort.abort();release();},60000);
try{
 const probe=createServer();await new Promise((ok,no)=>{probe.once('error',no);probe.listen(0,'127.0.0.1',ok)});const port=probe.address().port&~1;await new Promise(ok=>probe.close(ok));
 result.port=port;
 const a=join(home,'lan'),b=join(home,'private');for(const d of[a,b])mkdirSync(d,{mode:0o700});
 const aw=await api.workspaceCommand(a,['add',a]);await api.workspaceCommand(b,['add',b]);
 ld=api.createDaemonChats(a);pd=api.createDaemonChats(b);ls=api.createCliScheduler(a);ps=api.createCliScheduler(b);
 lan=await api.createCliRemote(a,ld,ls,{port,discovery:{async start(){},stop(){}}});
 priv=await api.createCliRemote(b,pd,ps,{port,loopbackOnly:true,discovery:{async start(){},stop(){}}});
 await lan.state.commitLanPort(port);await priv.state.commitLanPort(port);
 let reached;const blocked=new Promise(ok=>reached=ok);const gate=new Promise(ok=>release=ok);let delayed=false;
 NetServer.prototype.listen=function(...args){if(!delayed&&args[0]===port&&args[1]==='::'){delayed=true;reached();gate.then(()=>originalListen.apply(this,args));return this;}return originalListen.apply(this,args);};
 result.stage='LAN preflight';const starting=lan.start();void starting.catch(()=>{});
 await Promise.race([blocked,starting.then(()=>{throw new Error('LAN bind gate not reached')})]);
 result.stage='private actual bind';await priv.start();result.privateStatus=await priv.service.status();
 release();result.stage='LAN actual bind';await starting;NetServer.prototype.listen=originalListen;
 const status=await lan.service.status();result.lanStatus={running:status.running,port:status.lanPort};result.privateStatus={running:result.privateStatus.running,port:result.privateStatus.lanPort};
 result.bothReadySamePort=status.running&&result.privateStatus.running&&status.lanPort===result.privateStatus.port;
 assert.equal(result.bothReadySamePort,true);
 for(const [name,dir]of[['lan',a],['private',b]]){
  const ca=readFileSync(join(dir,'remote-tls/ca-certificate.pem')),leaf=readFileSync(join(dir,'remote-tls/server-certificate.pem'));assert.ok(ca.length<=65536&&leaf.length<=65536);
  writeFileSync(join(kept,`${name}-disk-ca.pem`),ca,{mode:0o600,flag:'wx'});writeFileSync(join(kept,`${name}-disk-leaf.pem`),leaf,{mode:0o600,flag:'wx'});
  const c=new X509Certificate(ca),l=new X509Certificate(leaf);result[name+'Identity']={caSha256:digest(c.raw),leafSha256:digest(l.raw),caSelfSignature:c.verify(c.publicKey),leafSignature:l.verify(c.publicKey)};
 }
 const ca=readFileSync(join(a,'remote-tls/ca-certificate.pem'));const issued=await lan.state.issueDevice({name:'Owned bind proof',type:'iphone',clientVersion:'diagnostic'});
 result.stage='original strict request';result.requests++;
 try{
  await new Promise((ok,no)=>{const req=request({hostname:'127.0.0.1',port,ca,path:'/api/aiden/v1/workspaces',headers:{authorization:`Bearer ${issued.credential}`,'aiden-protocol-version':'1'},signal:abort.signal},res=>{const chunks=[];let size=0;res.on('data',c=>{size+=c.length;if(size>65536)req.destroy(new Error('response budget'));else chunks.push(c)});res.on('error',no);res.on('end',()=>{try{assert.equal(res.statusCode,200);assert.deepEqual(JSON.parse(Buffer.concat(chunks).toString()).workspaces.map(w=>w.id),[aw.id]);result.ownEndpointReached=true;ok();}catch(error){no(error)}})});
   observation=observeQuestionTls(req,ca,{ordinal:1,method:'GET',routeClass:'workspaces',identityDirectory:join(a,'remote-tls')});req.setTimeout(15000,()=>req.destroy(new Error('original strict request deadline')));req.on('error',no);req.end();});
 }catch(error){result.strictErrorCode=typeof error.code==='string'?error.code:null;result.publicCapture=observation?.directory??null;
  if(observation?.directory){for(const name of['request-ca.pem','request-peer-chain.pem','disk-ca.pem','disk-leaf.pem','failure.json']){try{const data=readFileSync(join(observation.directory,name));assert.ok(data.length<=393216);writeFileSync(join(kept,name),data,{mode:0o600,flag:'wx'});}catch{}}}
 }
 if(result.publicCapture){const peer=new X509Certificate(readFileSync(join(kept,'request-peer-chain.pem')));result.actualPeerSha256=digest(peer.raw);result.peerIsPrivateLeaf=result.actualPeerSha256===result.privateIdentity.leafSha256;result.peerIsLanLeaf=result.actualPeerSha256===result.lanIdentity.leafSha256;result.peerVerifiesWithLanCa=peer.verify(new X509Certificate(ca).publicKey);}
 assert.equal(result.ownEndpointReached,true,'Published LAN endpoint must reach its own service under its original CA');
 result.stage='own endpoint verified';
}catch(error){result.assertionFailed=true;result.failureCode=typeof error.code==='string'?error.code:null;process.exitCode=1;}
finally{
 release();NetServer.prototype.listen=originalListen;clearTimeout(deadline);
 for(const remote of[lan,priv]){try{if(remote)await remote.stop()}catch{result.cleanupErrors++}}
 for(const scheduler of[ls,ps]){try{if(scheduler)await scheduler.service.stopAndSettle()}catch{result.cleanupErrors++}}
 try{rmSync(root,{recursive:true,force:true});result.privateRootRemoved=true}catch{result.privateRootRemoved=false;process.exitCode=1}
 writeFileSync(join(kept,'result.json'),JSON.stringify(result,null,2)+'\n',{mode:0o600,flag:'wx'});console.log(`Public dual-family proof: ${kept}`);
}
