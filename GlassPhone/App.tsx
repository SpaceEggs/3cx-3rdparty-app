import { mount, signal, Text, View } from "nsh";
import { Window } from "nsh/desktop";

const contacts = [
  ["陈宇航","801","呼入","10:42","#3679c2"],
  ["苏雨桐","603","未接","10:18","#956bd2"],
  ["张明远","806","手机接听","09:12","#138574"],
  ["许安然","812","呼出","昨天","#bc7042"],
  ["技术支持","600","未接","昨天","#586880"],
  ["刘佳宁","803","呼出","周一","#ba6479"]
]
const ink="#162846"
const control={glassEffect:"regular interactive",backdropFilter:"blur(18px)",alignItems:"center",justifyContent:"center",borderRadius:38} as const
function App(){
 const number=signal("")
 const status=signal("待机")
 const muted=signal(false)
 const missed=signal(false)
 function end(){status.set("待机");number.set("");muted.set(false)}
 function call(n:string){number.set(n||"801");status.set("通话中")}
 return <View style={{flex:1,padding:16,flexDirection:"row",backgroundImage:"linear-gradient(145deg, #c0dcfb 0%, #fff0e7 38%, #b4cfff 68%, #849de0 100%)"}}>
  <View style={{width:300,glassEffect:"regular",borderRadius:28,padding:20,gap:12}}>
   <View style={{flexDirection:"row",alignItems:"center",justifyContent:"space-between",height:42}}>
    <Text style={{color:ink,fontSize:21,fontWeight:"bold"}}>通话记录</Text>
    <View style={{...control,width:62,height:34}} onPress={()=>missed.set(!missed())}><Text style={{color:ink}}>{missed()?"全部":"未接"}</Text></View>
   </View>
   <Each of={contacts.filter(c=>!missed()||c[2]==="未接")}>{c=>
    <View onPress={()=>{if(status()==="待机")call(c()[1])}} style={{flexDirection:"row",gap:12,alignItems:"center",height:64}}>
     <View style={{width:42,height:42,borderRadius:21,backgroundColor:c()[4],justifyContent:"center",alignItems:"center"}}><Text style={{fontSize:18,color:"white"}}>{c()[0].slice(0,1)}</Text></View>
     <View style={{flex:1,gap:4}}>
      <Text style={{fontSize:15,fontWeight:"600",color:c()[2]==="未接"?"#be3040":ink}}>{c()[0]}</Text>
      <Text style={{fontSize:12,color:"#465775"}}>{c()[2]+" · "+c()[1]}</Text>
     </View>
     <Text style={{fontSize:12,color:"#465775"}}>{c()[3]}</Text>
    </View>}
   </Each>
   <View style={{flex:1}}/>
   <Text style={{fontSize:12,color:"#465775"}}>声桥   ·   3CX 分机 205   ·   模拟环境</Text>
  </View>
  <View style={{flex:1,alignItems:"center",justifyContent:"center",gap:14}}>
   <Text style={{fontSize:14,color:ink}}>{status()==="待机"?"林晓   ·   205":status()+(muted()?"   ·   已静音":"")}</Text>
   <Text style={{fontSize:number().length>10?21:30,color:ink,height:48}}>{number()||"输入号码"}</Text>
   <Each of={["123","456","789","*0#"]}>{row=>
    <View style={{flexDirection:"row",gap:22}}>
     <Each of={row().split("")}>{key=>
      <View style={{...control,width:70,height:70}} onPress={()=>{if(status()==="待机") number.set((number()+key()).slice(0,16))}}>
       <Text style={{fontSize:28,color:ink}}>{key()}</Text>
       <Text style={{fontSize:10,color:ink,letterSpacing:1.5}}>{["+", " ", "ABC","DEF","GHI","JKL","MNO","PQRS","TUV","WXYZ"][Number(key())]||""}</Text>
      </View>}
     </Each>
    </View>}
   </Each>
   <View style={{flexDirection:"row",gap:16,alignItems:"center"}}>
    <View style={{...control,width:78,height:44}} onPress={()=>{if(status()==="待机"){number.set("603");status.set("来电")}else if(status()==="来电")end();else muted.set(!muted())}}>
     <Text style={{color:ink}}>{status()==="待机"?"模拟来电":status()==="来电"?"拒接":muted()?"取消静音":"静音"}</Text>
    </View>
    <View style={{...control,width:74,height:74,glassTintColor:status()==="待机"||status()==="来电"?"#00aa53":"#dc3848"}} onPress={()=>{if(status()==="待机"||status()==="来电")call(number());else end()}}>
     <Text style={{fontSize:17,fontWeight:"bold",color:"white"}}>{status()==="待机"?"拨打":status()==="来电"?"接听":"挂断"}</Text>
    </View>
    <View style={{...control,width:78,height:44}} onPress={()=>{if(status()==="待机")number.set(number().slice(0,-1));else if(status()!=="来电")status.set(status()==="保持中"?"通话中":"保持中")}}>
     <Text style={{color:ink}}>{status()==="待机"?"退格":status()==="保持中"?"恢复":status()==="来电"?"等待接听":"保持"}</Text>
    </View>
   </View>
  </View>
 </View>
}
mount(()=><Window id="main" title="声桥 · Liquid Glass" defaultSize={{width:760,height:636}}>{App}</Window>)
