import { open, test } from "nsh/test";
test("拨号与来电",async()=>{
 const app=await open("./App.tsx",{width:760,height:636,platform:"macos"})
 for(const key of ["8","0","1","拨打","保持","恢复","静音","取消静音","挂断","模拟来电","接听","挂断"])await app.press(key)
 await app.waitFor("输入号码")
})
