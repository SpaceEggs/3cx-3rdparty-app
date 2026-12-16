/// <reference types="node" />
// Process transport for the integration harness. Never imported by App.tsx.
import {spawn} from "node:child_process";
import {createInterface} from "node:readline";
import type {Writable} from "node:stream";
import type {Host} from "../state/store";
import type {AudioRoute,UiEvent} from "./contracts";

type Hooks = {
  source?: (method:Parameters<Host["pickSource"]>[0])=>Promise<string|null>;
  savePath?:()=>Promise<string|null>;
  route?:()=>Promise<AudioRoute|null>;
  settings?:()=>Promise<void>;
  screenPermission?:()=>Promise<boolean>;
  screenSettings?:()=>Promise<void>;
  observe?:(stream:"stdin"|"stdout"|"stderr",line:string)=>void;
  // A separate inherited pipe carries native test fixtures, outside JSON.
  fixturePipe?:(pipe:Writable)=>number;
};

export class StdioHost implements Host{
  private readonly child;
  private readonly pending=new Map<number,{resolve:(value:unknown)=>void,reject:(err:Error)=>void}>();
  private serial=0;
  readonly exited:Promise<number>;
  constructor(binary:string,args:string[],private readonly hooks:Hooks={}){
    const child=this.child=spawn(binary,args,{stdio:["pipe","pipe","pipe",hooks.fixturePipe?"pipe":"ignore"]});
    const fail=()=>{
      for(const entry of this.pending.values()) entry.reject(new Error("HostUnavailable"));
      this.pending.clear();
    };
    this.exited=new Promise(resolve=>{
      child.on("error",()=>{fail();resolve(-1)});
      child.on("close",code=>{fail();resolve(code??-1)});
    });
    child.stdin!.on("error",fail);
    child.stderr!.on("data",chunk=>hooks.observe?.("stderr",String(chunk)));
    createInterface({input:child.stdout!}).on("line",line=>{
      hooks.observe?.("stdout",line);
      try{
        const reply=JSON.parse(line);
        const item=this.pending.get(reply.id);
        if(!item||reply.jsonrpc!=="2.0")throw new Error();
        this.pending.delete(reply.id);
        if(reply.error)item.reject(new Error(reply.error.message==="RevisionGap"?"RevisionGap":"HostRejected"));
        else item.resolve(reply.result);
      }catch{fail();child.kill();}
    });
  }
  request<T>(method:string,params:object={}):Promise<T>{
    if(this.child.exitCode!==null||!this.child.stdin?.writable)return Promise.reject(new Error("HostUnavailable"));
    const id=++this.serial;
    const line=JSON.stringify({jsonrpc:"2.0",id,method,params});
    this.hooks.observe?.("stdin",line);
    return new Promise<T>((resolve,reject)=>{
      this.pending.set(id,{resolve:value=>resolve(value as T),reject});
      this.child.stdin!.write(line+"\n");
    });
  }
  dispatch_ui_json(json:string){return this.request<string>("dispatch_ui_json",{json});}
  events_since(revision:number){return this.request<UiEvent[]>("events_since",{revision});}
  async pickSource(method:Parameters<Host["pickSource"]>[0]){
    const pipe=this.child.stdio[3];
    if(method==="file"&&this.hooks.fixturePipe&&pipe){
      const size=this.hooks.fixturePipe(pipe as Writable);
      return this.request<string>("import_file",{pipe_length:size});
    }
    const path=await this.hooks.source?.(method);
    return path?this.request<string>("import_file",{path}):null;
  }
  async prepareScreenQr(){return this.hooks.screenPermission?.()??false;}
  async openScreenSettings(){await this.hooks.screenSettings?.();}
  async saveDiagnostics(json:string){
    const path=await this.hooks.savePath?.();
    return path?this.request<boolean>("save_diagnostics",{json,path}):false;
  }
  async chooseOutput(){
    const route=await this.hooks.route?.()??null;
    return this.request<AudioRoute|null>("choose_output",{route});
  }
  async openSettings(){await this.hooks.settings?.();}
  testMicrophone(){return this.request<boolean>("test_microphone");}
  persistHistory(){return this.request<boolean>("persist_history");}
  async quit(force=false){
    if(await this.request<boolean>("quit",{force})){
      this.child.stdin?.end();
      if(await this.exited!==0)throw new Error("HostUnavailable");
      return true;
    }
    return false;
  }
  close(){if(this.child.exitCode===null)this.child.kill();}
}
