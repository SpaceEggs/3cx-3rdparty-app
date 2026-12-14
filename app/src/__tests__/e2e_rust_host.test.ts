import {test,expect} from "bun:test";
import {execFileSync} from "node:child_process";
import {mkdtempSync,mkdirSync,readFileSync,readdirSync,rmSync,statSync} from "node:fs";
import {tmpdir} from "node:os";
import {resolve,join,dirname} from "node:path";
import {fileURLToPath} from "node:url";
import {StdioHost} from "../bridge/stdioHost";
import {SoftphoneBridgeClient} from "../bridge/client";
import type {CallHistoryItem,UiSnapshot} from "../bridge/contracts";

function build(){
  const cwd=fileURLToPath(new URL("../../../",import.meta.url).href);
  let cargo=process.env.CARGO||"cargo";
  if(cargo==="cargo"){
    try{cargo=execFileSync("rustup",["which","cargo"],{encoding:"utf8",stdio:["ignore","pipe","ignore"]}).trim();}catch{}
  }
  const lines=execFileSync(cargo,["build","--offline","--locked","-p","softphone-desktop-runtime","--message-format=json"],{cwd,encoding:"utf8",maxBuffer:16*1024*1024,env:{...process.env,PATH:dirname(cargo)+":"+process.env.PATH},stdio:["ignore","pipe","ignore"]});
  for(const line of lines.trim().split("\n")){
    const artifact=JSON.parse(line);
    if(artifact.target?.name==="softphone-desktop-host"&&artifact.executable)return artifact.executable as string;
  }
  throw new Error("Missing host executable");
}

test("real Rust desktop process, event recovery, encrypted restart and removal",async()=>{
 const binary=build();
 const root=mkdtempSync(join(tmpdir(),"softphone-e2e-"));
 const data=resolve(root,"data");
 mkdirSync(data,{mode:0o700});
 const path=join(root,"report.json");
 const secrets=["FAKE_AUTH_PASS","FAKE_TUNNEL_PASS","FAKE_AUTH_ID"];
 const name="Synthetic Operator",number="00088331";
 const leaks=(s:string)=>secrets.some(secret=>s.includes(secret));
 let leaked=false,stderr=false;
 let host:StdioHost|undefined;
 function start(){
    host=new StdioHost(binary,["--data-dir",data,"--test-vault-file",join(data,"fixture.keyfile")],{
      observe(stream,line){leaked ||= leaks(line);stderr ||= stream==="stderr"&&line.length>0;},
      savePath:async()=>path,
      fixturePipe(pipe){
        const payload=Buffer.from(`<tconfig><ConfigVersion>2</ConfigVersion><PbxVersion>20</PbxVersion><CryptoVersion>0</CryptoVersion><Extension>205</Extension><AccountName>${name}</AccountName><EXTGUID>fixture-guid</EXTGUID><AuthID>${secrets[2]}</AuthID><AuthPass>${secrets[0]}</AuthPass><PBXPublicAddr>pbx.invalid</PBXPublicAddr><PBXSipPort>5060</PBXSipPort><UseTunnel>1</UseTunnel><TunnelPort>5090</TunnelPort><TunnelPass>${secrets[1]}</TunnelPass></tconfig>`);
        pipe.end(payload);
        return payload.length;
      },
    });
    return host;
 }
 function audit(){
    for(const entry of readdirSync(root,{recursive:true})){
      const file=join(root,String(entry));
      if(!statSync(file).isFile())continue;
      const contents=readFileSync(file,"latin1");
      expect(leaks(contents)||contents.includes(name)||contents.includes(number)).toBe(false);
    }
    expect(leaked).toBe(false);expect(stderr).toBe(false);
 }
 try{
    const first=start();
    let state:UiSnapshot|undefined;
    const client=new SoftphoneBridgeClient(first,s=>state=s);
    const initial=await client.getSnapshot();
    expect(initial.revision).toBe(0);
    expect(initial.status.indicator).toBe("Offline");
    expect(initial.account).toBeNull();
    const handle=await first.pickSource("file");
    if(!handle||!/^[a-f0-9]{32}$/.test(handle))throw new Error("Missing opaque source");
    const preview=await client.dispatch({type:"previewImport",source_handle:handle});
    if(preview.type!=="accountPreview")throw new Error("Preview rejected");
    const result=await client.dispatch({type:"commitImport",preview_id:preview.import.preview_id,options:{replace:null,confirm_extension_identity:false}});
    if(result.type!=="accountState")throw new Error("Commit rejected");
    const id=result.account.account_id;
    expect(result.account.preview.extension).toBe("205");
    expect(result.account.preview.pbx_host).toBe("pbx.invalid");
    expect(result.account.preview.account_name).toBe(name);
    expect(/AuthPass|TunnelPass|AuthID/i.test(JSON.stringify([preview,result]))).toBe(false);
    await expect(first.events_since(0)).rejects.toThrow("RevisionGap");
    await client.poll();
    expect(state?.profile).toBe("Available");
    const startRevision=client.revision;
    for(const profile of ["Dnd","Away"] as const){
      const r=await client.dispatch({type:"setPresence",profile});
      expect(r.type).toBe("ok");
      await client.poll();expect(state?.profile).toBe(profile);
    }
    const events=await first.events_since(startRevision);
    expect(events.map(e=>e.revision)).toEqual([startRevision+1,startRevision+2]);
    expect(client.revision).toBe(startRevision+2);
    expect(await first.testMicrophone()).toBe(true);
    await client.dispatch({type:"previewDiagnostics"});
    const report=await client.dispatch({type:"exportDiagnostics"});
    if(report.type!=="diagnostics")throw new Error("Missing export");
    await expect(first.saveDiagnostics('{"AuthPass":"blocked"}')).rejects.toThrow("HostRejected");
    expect(await first.saveDiagnostics(report.json)).toBe(true);
    expect(statSync(path).mode&0o777).toBe(0o600);
    const row:CallHistoryItem={account_id:id,call_id:"fixture",server_id:"server-1",peer_name:name,peer_number:number,direction:"Incoming",anonymous:false,result:"Missed",started_at_utc:10,answered_at_utc:null,ended_at_utc:11,duration_sec:0,source:"Server",sync_status:"Synced"};
    await first.request("test_history_page",{account_id:id,items:[row]});
    expect(await first.persistHistory()).toBe(true);
    expect(await first.quit()).toBe(true);
    const file=join(data,id+".h1.enc");
    expect(readFileSync(file).subarray(0,4).toString()).toBe("3CXH");
    audit();
    const second=start();
    const resumed=new SoftphoneBridgeClient(second);
    const snapshot=await resumed.getSnapshot();
    expect(snapshot.account?.account_id).toBe(id);
    expect(snapshot.missed_count).toBe(1);
    expect(snapshot.status.indicator).toBe("Offline");
    const page=await resumed.dispatch({type:"listHistory",query:null,cursor:null,filter:"All"});
    if(page.type!=="historyPage")throw new Error("History not restored");
    expect(page.items.length).toBe(1);
    expect(page.items[0].peer_number===number&&page.items[0].peer_name===name).toBe(true);
    expect((await resumed.dispatch({type:"removeAccount",account_id:id})).type).toBe("ok");
    expect((await resumed.getSnapshot()).account).toBeNull();
    expect(readdirSync(data).some(s=>s.includes(".h1."))).toBe(false);
    await second.quit();audit();
    const empty=start();
    expect((await new SoftphoneBridgeClient(empty).getSnapshot()).account).toBeNull();
    await empty.quit();audit();
 }finally{host?.close();rmSync(root,{recursive:true,force:true});}
},120000);
