// «Процессор»: power and current limits, ratios and voltage offsets. What is sent is checked again by the app.
(()=>{
  const panel=$("#processor");
  // The settings of this processor by name, an Intel and a Ryzen have their own. «As in the BIOS» is 0, for a voltage and the curve null: there 0 is a value.
  let state,draft,KEYS=[],BIOS={};
  const node=(tag,text,cls)=>{const n=document.createElement(tag);n.textContent=text||"";if(cls)n.className=cls;return n};
  // A limit the BIOS switched off has the end of its slider above every processor.
  const FREE={long:400,short:400,current:511},volts=key=>state.offsets[key];
  // The cores and the L3 cache share one supply, it follows the higher of the two: one slider moves both and shows that one.
  const both=key=>key==="offset"&&volts("offset")&&volts("cache")?["offset","cache"]:[key];
  const bios=key=>volts(key)?volts(key)[0]:state.bios[key]??FREE[key]??0,changed=key=>draft[key]!==BIOS[key];
  const own=key=>Math.max(...both(key).map(bios)),less=key=>both(key).some(changed);
  const value=key=>Math.max(...both(key).map(k=>changed(k)?draft[k]:bios(k)));
  const edited=()=>KEYS.some(key=>draft[key]!==state.settings[key]);
  let rows=[];
  // The slider covers the usual values, the field takes everything from `least` to `most`.
  function line(title,key,least,most,usual,note){
    const label=node("label",title,"gpuLine"),range=node("input"),number=node("input","","inp"),out=node("output"),unlimited=!volts(key)&&state.bios[key]==null;
    const max=unlimited?own(key):Math.max(most,own(key)),low=Math.min(own(key),Math.max(least,Math.min(usual[0],own(key)))),high=Math.min(max,Math.max(usual[1],own(key)));
    Object.assign(range,{type:"range",min:low,max:high,step:1});Object.assign(number,{type:"number",min:least,max,step:1,title:"От "+least+" до "+max});
    range.setAttribute("aria-label",title);
    label.show=()=>{range.value=value(key);if(document.activeElement!==number)number.value=value(key);range.style.setProperty("--p",(range.value-low)/(high-low||1)*100+"%");out.textContent=note(value(key))+(unlimited?", в BIOS без лимита":less(key)?", в BIOS "+own(key):", как в BIOS")};
    const set=v=>{
      v=Number.isFinite(v)?Math.round(v):own(key);
      // A laptop may have less than the lowest that can be chosen: asking for still less leaves it as the BIOS set it.
      v=v<least&&own(key)<least?own(key):Math.min(Math.max(v,least),max);both(key).forEach(k=>draft[k]=v===own(key)?BIOS[k]:v);
      // The long limit is never above the short one.
      if(key==="long"&&value("long")>value("short"))draft.short=draft.long;
      if(key==="short"&&value("short")<value("long"))draft.long=draft.short;
      show();
    };
    range.oninput=()=>set(+range.value);number.onchange=()=>{set(number.value===""?NaN:+number.value);number.value=value(key)};
    label.append(range,number,out);return label;
  }
  function show(){
    rows.forEach(r=>r.show());
    $("#cpuChanged p").textContent=state.stopped&&!edited()?"Прошлые настройки не включены. Включить их снова?":"Настройки изменены, процессор их ещё не получил.";
    $("#cpuChanged").hidden=!edited()&&!(state.stopped&&KEYS.some(less));$("#cpuBios").hidden=!KEYS.some(less);
  }
  function build(){
    const [watts,ratio,amperes,degrees]=state.least,fill=(id,open,closed,lines)=>{const box=$(id).lastElementChild;box.replaceChildren(...(open?lines():[node("p",closed,"diskNote")]))};
    rows=[];const add=(...a)=>{const row=line(...a);rows.push(row);return row};
    // A Ryzen: the app says which cards and sliders there are.
    if(state.cards){state.cards.forEach((card,i)=>{const id=["#cpuPower","#cpuRatios","#cpuVolts"][i],[title,note]=$(id).querySelectorAll("b,small");title.textContent=card.title;note.textContent=card.note;fill(id,card.rows.length,card.closed,()=>card.rows.map(r=>add(r.title,r.key,r.least,r.most,r.usual,()=>r.unit)))});show();return}
    fill("#cpuPower",state.power||state.current||state.bios.heat,"BIOS запрещает менять мощность из Windows.",()=>[...(state.power?[add("Длительная","long",watts,state.most[0],[0,400],()=>"Вт"),add("Короткая","short",watts,state.most[0],[0,400],()=>"Вт")]:[]),...(state.current?[add("Ток (IccMax)","current",amperes,state.most[1],[0,400],()=>"А")]:[]),...(state.bios.heat?[add("Температура","heat",degrees,own("heat"),[0,0],()=>"°C")]:[])]);
    fill("#cpuRatios",state.ratios||state.bios.ring,"BIOS или процессор не дают менять множители.",()=>[[state.bios.efficient?"P-ядра":"Ядра","performance"],["E-ядра","efficient"],["Ring (кэш L3)","ring"]].filter(([,key])=>state.bios[key]&&(state.ratios||key==="ring")).map(([title,key])=>add(title,key,ratio,own(key),[0,0],v=>"= "+v*100+" МГц")));
    const one=both("offset").length>1,offsets=[[one?"Ядра и кэш L3":"Ядра","offset"],["Кэш L3 (Ring)","cache"],["Кэш L2 E-ядер","l2"]].filter(([,key])=>volts(key)&&!(one&&key==="cache"));
    fill("#cpuVolts",offsets.length,state.unknownVolts?"На Core Ultra Pulse напряжение и лимит тока пока не меняет: как они там устроены, не проверено.":"BIOS или процессор не дают менять напряжение, либо в BIOS задано постоянное.",()=>offsets.map(([title,key])=>add(title,key,...volts(key).slice(1),[-250,100],()=>"мВ")));
    show();
  }
  function render(){
    const who=$("#cpuWho"),bad=state.error||state.stopped||state.refused;
    who.textContent=bad||(state.active?"Действуют ваши настройки.":"Действуют настройки BIOS.");
    who.classList.toggle("bad",!!bad);who.classList.toggle("ok",!bad&&state.active);
    $("#cpuRest").hidden=!state.bios;
  }
  function receive(m){
    KEYS=Object.keys(m.settings);BIOS=Object.fromEntries(KEYS.map(key=>[key,["offset","cache","l2","curve"].includes(key)?null:0]));
    const fresh=!draft||!edited()||JSON.stringify([state.bios,state.offsets])!==JSON.stringify([m.bios,m.offsets]);
    state=m;
    if(fresh)draft={...m.settings};
    render();
    if(m.bios&&(fresh||!rows.length))build();
  }
  $("#cpuBios").onclick=()=>{draft={...BIOS};show()};
  const apply=()=>{state.settings={...draft};$("#cpuChanged").hidden=true;post({type:"limitsApply",settings:draft})};
  $("#cpuApply").onclick=apply;
  // Stopped, the saved settings are not in force: the way back is to those of the BIOS.
  $("#cpuReset").onclick=()=>{draft={...(state.stopped?BIOS:state.settings)};show();if(state.stopped)apply()};

  let clock;
  const ask=()=>{clearTimeout(clock);if(!panel.classList.contains("on")||document.hidden)return;post({type:"monitor",view:"Процессор"});clock=setTimeout(ask,2000)};
  $('nav [data-page="processor"]').addEventListener("click",()=>{post({type:"limits"});setTimeout(ask)});
  document.addEventListener("visibilitychange",ask);
  function live(groups){
    const d=window.mainTiles(groups,"Процессор");if(!d)return;
    $("#cpuName").textContent=d.name||"Процессор";$("#cpuLive").replaceChildren(d.tiles);
  }
  if(window.chrome?.webview)window.chrome.webview.addEventListener("message",({data:m})=>{
    if(m.type==="limits")receive(m);
    if(m.type==="monitor"&&m.data&&panel.classList.contains("on"))live(m.data.groups);
  });
  // A plain browser shows an example.
  else receive({settings:{long:125,short:180,performance:0,efficient:0,ring:0,current:0,heat:0,offset:null,cache:null,l2:null},offsets:{offset:[-50,-500,100],cache:[-50,-500,100],l2:[0,-500,100]},least:[35,16,100,60],most:[4095,511],bios:{long:250,short:250,performance:54,efficient:43,ring:48,current:307,heat:100},current:true,power:true,ratios:true,active:true});
})();
