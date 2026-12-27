// «Процессор»: power limits and ratios, only down from what the BIOS set, and the undervolt. What is sent is checked again by the app.
(()=>{
  const panel=$("#processor"),KEYS=["long","short","performance","efficient","offset"],BIOS={long:0,short:0,performance:0,efficient:0,offset:null};
  let state,draft;
  const node=(tag,text,cls)=>{const n=document.createElement(tag);n.textContent=text||"";if(cls)n.className=cls;return n};
  // A limit the BIOS switched off has the end of its slider above every processor.
  const FREE=400,top=key=>key==="offset"?state.offset[2]:state.bios[key]??(key==="long"||key==="short"?FREE:0);
  const own=key=>key==="offset"?state.offset[0]:top(key),less=key=>draft[key]!==BIOS[key];
  const value=key=>less(key)?Math.min(draft[key],top(key)):own(key);
  const edited=()=>KEYS.some(key=>draft[key]!==state.settings[key]);
  let rows=[];
  function line(title,key,least,note){
    const label=node("label",title,"gpuLine"),range=node("input"),number=node("input","","inp"),out=node("output"),max=top(key);
    Object.assign(range,{type:"range",min:least,max,step:1});Object.assign(number,{type:"number",min:least,max,step:1});
    range.setAttribute("aria-label",title);
    label.show=()=>{range.value=value(key);if(document.activeElement!==number)number.value=value(key);range.style.setProperty("--p",(value(key)-least)/(max-least||1)*100+"%");out.textContent=note(value(key))+(less(key)?key==="offset"?", в BIOS "+own(key):"":key!=="offset"&&state.bios[key]==null?", в BIOS без лимита":", как в BIOS")};
    const set=v=>{
      v=Math.min(Math.max(Number.isFinite(v)?Math.round(v):own(key),least),max);draft[key]=v===own(key)?BIOS[key]:v;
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
    const [watts,ratio]=state.least,fill=(id,open,closed,lines)=>{const box=$(id).lastElementChild;box.replaceChildren(...(open?lines():[node("p",closed,"diskNote")]))};
    rows=[];const add=(...a)=>{const row=line(...a);rows.push(row);return row};
    fill("#cpuPower",state.power,"BIOS запрещает менять мощность из Windows.",()=>[add("Длительная","long",watts,()=>"Вт"),add("Короткая","short",watts,()=>"Вт")]);
    fill("#cpuRatios",state.ratios,"BIOS или процессор не дают менять множители.",()=>[["P-ядра","performance"],["E-ядра","efficient"]].filter(([,key])=>state.bios[key]).map(([title,key])=>add(title,key,ratio,v=>"= "+v*100+" МГц")));
    fill("#cpuVolts",state.offset,"BIOS или процессор не дают менять напряжение, либо в BIOS задано постоянное.",()=>[add("Смещение","offset",state.offset[1],()=>"мВ")]);
    show();
  }
  function render(){
    const who=$("#cpuWho"),bad=state.error||state.stopped;
    who.textContent=bad||(state.active?"Действуют ваши настройки.":"Действуют настройки BIOS.");
    who.classList.toggle("bad",!!bad);who.classList.toggle("ok",!bad&&state.active);
    $("#cpuRest").hidden=!state.bios;
  }
  function receive(m){
    const fresh=!draft||!edited()||JSON.stringify([state.bios,state.offset])!==JSON.stringify([m.bios,m.offset]);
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
  else receive({settings:{long:125,short:180,performance:0,efficient:0,offset:null},offset:[-50,-150,0],least:[35,16],bios:{long:250,short:250,performance:54,efficient:43},power:true,ratios:true,active:true});
})();
