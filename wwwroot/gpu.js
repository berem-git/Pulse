// «Видеокарта»: profiles, voltage and clock, fans. What is sent is checked again by the app.
(()=>{
  const panel=$("#gpu"),TRIAL="Попробовать 20 секунд";
  let state,draft,picked="",fans;
  const node=(tag,text,cls)=>{const n=document.createElement(tag);n.textContent=text||"";if(cls)n.className=cls;return n};
  const signed=n=>(n>0?"+":n<0?"−":"")+Math.abs(n);
  const radeon=()=>!!state.limits?.volts;
  const all=()=>[...(state.presets||[]),...state.profiles];
  const own=id=>state.profiles.some(p=>p.id===id);

  function hint(p){
    const parts=[];
    if(p.points?.length)parts.push("кривая с карты");
    if(p.cap)parts.push("до "+p.cap+" мВ");
    if(p.volts)parts.push(signed(p.volts)+" мВ");
    if(p.core)parts.push(signed(p.core)+" МГц");
    if(p.memory)parts.push("память "+signed(p.memory));
    if(p.power!==100)parts.push("мощность "+p.power+" %");
    if(p.fan)parts.push("свои обороты");
    return parts.join(", ")||"как сделал производитель";
  }
  function pick(id){
    const p=all().find(p=>p.id===id);if(!p)return;
    picked=id;draft=structuredClone(p);
    if(!own(id))draft.name=id==="factory"?"Мой профиль":p.name+" (мой)";
    editor();tiles();graph();
  }
  function tiles(){
    const groups=[["Готовые профили",(state.presets||[]).filter(p=>!p.id.startsWith("uv"))],["Андервольт",(state.presets||[]).filter(p=>p.id.startsWith("uv"))],["Мои профили",state.profiles]];
    $("#gpuProfiles").replaceChildren(...groups.filter(g=>g[1].length).flatMap(([title,list])=>{
      const grid=node("div","","gpuGrid");
      for(const p of list){
        const b=node("button","","gpuTile"),on=state.applied?.id===p.id;
        b.append(node("b",p.name),node("small",hint(p)));
        if(on)b.append(node("em","включён"));
        b.classList.toggle("on",on);b.classList.toggle("picked",picked===p.id);b.setAttribute("aria-pressed",String(on));
        b.onclick=()=>{pick(p.id);post({type:"gpuUse",id:p.id})};
        grid.append(b);
      }
      return [node("h3",title),grid];
    }));
  }

  // ---- voltage and clock
  const clockAt=(curve,mv)=>curve.reduce((best,p)=>Math.abs(p[0]-mv)<Math.abs(best[0]-mv)?p:best)[1];
  // The curve the profile makes, as `plan` in tuning.rs does it.
  function planned(){
    const stock=state.stock||[];
    if(!stock.length||draft.points?.length)return [];
    if(radeon()){
      const volts=stock.map(p=>p[0]),low=Math.min(...volts),high=Math.max(...volts),top=stock.at(-1)[1]+draft.core;
      return stock.map(([mv,mhz],i)=>[mv+Math.round(draft.volts*(high===low?1:(mv-low)/(high-low))),i===stock.length-1?top:Math.min(mhz,top)]);
    }
    if(!draft.cap)return stock.map(([mv,mhz])=>[mv,mhz+draft.core]);
    const near=stock.reduce((best,p,i)=>Math.abs(p[0]-draft.cap)<Math.abs(stock[best][0]-draft.cap)?i:best,0);
    const top=stock[near][1]+draft.core;let last=0;
    return stock.map(([mv,mhz],i)=>[mv,last=Math.max(last,i>near?top+16:i>near-25?mhz+draft.core:mhz)]);
  }
  let scale;
  function graph(){
    const svg=$("#gpuGraph"),lines=[["now",state.curve||[]],["stock",state.stock||[]],["wish",draft?planned():[]]].filter(l=>l[1].length>1);
    $("#gpuGraphBox").hidden=!lines.length;if(!lines.length)return;
    const W=svg.clientWidth||900,H=260,L=48,R=14,T=12,B=26,all=lines.flatMap(l=>l[1]);
    const x0=radeon()?Math.floor(Math.min(...all.map(p=>p[0]))/50)*50:700,x1=Math.ceil(Math.max(...all.map(p=>p[0]))/50)*50;
    const seen=all.filter(p=>p[0]>=x0).map(p=>p[1]),y0=Math.floor(Math.min(...seen)/250)*250,y1=Math.ceil((Math.max(...seen)+50)/250)*250;
    const X=mv=>L+(mv-x0)/(x1-x0)*(W-L-R),Y=mhz=>T+(1-(mhz-y0)/(y1-y0))*(H-T-B);
    scale={mv:x=>x0+(x-L)/(W-L-R)*(x1-x0),mhz:y=>y0+(1-(y-T)/(H-T-B))*(y1-y0)};
    svg.setAttribute("viewBox",`0 0 ${W} ${H}`);
    let g='<g class="grid">';
    for(let mv=x0;mv<=x1;mv+=x1-x0>300?100:50)g+=`<line x1="${X(mv)}" x2="${X(mv)}" y1="${T}" y2="${H-B}"/><text x="${X(mv)}" y="${H-8}" text-anchor="middle">${mv}</text>`;
    for(let mhz=y0;mhz<=y1;mhz+=y1-y0>1500?500:250)g+=`<line x1="${L}" x2="${W-R}" y1="${Y(mhz)}" y2="${Y(mhz)}"/><text x="${L-8}" y="${Y(mhz)+3}" text-anchor="end">${mhz}</text>`;
    g+="</g>";
    for(const [name,points] of lines)g+=`<polyline class="${name}" points="${points.filter(p=>p[0]>=x0).map(p=>X(p[0])+","+Y(p[1])).join(" ")}"/>`;
    const wish=draft&&!radeon()&&draft.cap&&planned();
    if(wish?.length)g+=`<circle class="pt" cx="${X(draft.cap)}" cy="${Y(clockAt(wish,draft.cap))}" r="7"/>`;
    svg.innerHTML=g;
    $("#gpuGraphHint").textContent=radeon()?"":state.stock?.length?"Нажмите на график: это напряжение и частота, выше которых карта не пойдёт.":"Заводская кривая появится после первого включения профиля из Pulse.";
  }
  const svg=$("#gpuGraph");
  function aim(e){
    if(!draft||radeon()||!state.stock?.length)return;
    const r=svg.getBoundingClientRect(),[least,most]=state.caps;
    draft.points=[];
    draft.cap=Math.round(Math.min(Math.max(scale.mv(e.clientX-r.left),least),most)/5)*5;
    const [low,high]=coreRange();
    draft.core=Math.min(Math.max(Math.round((scale.mhz(e.clientY-r.top)-clockAt(state.stock,draft.cap))/5)*5,low),high);
    editor();graph();
  }
  svg.addEventListener("pointerdown",e=>{svg.setPointerCapture(e.pointerId);aim(e)});
  svg.addEventListener("pointermove",e=>{if(e.buttons&1)aim(e)});

  const coreRange=()=>[Math.max(state.limits.core[0],-500),Math.min(state.limits.core[1],500)];
  function line(title,key,[min,max],step,unit,note){
    const label=node("label",title,"gpuLine"),range=node("input"),number=node("input","","inp"),out=node("output");
    Object.assign(range,{type:"range",min,max,step,value:draft[key]});Object.assign(number,{type:"number",min,max,step,value:draft[key]});
    range.setAttribute("aria-label",title);
    const show=()=>{range.style.setProperty("--p",(range.value-min)/(max-min||1)*100+"%");out.textContent=unit+(note?note(draft[key]):"")};
    const set=v=>{draft[key]=Math.min(Math.max(Math.round(v)||0,min),max);range.value=draft[key];show();note&&refreshNotes();graph()};
    range.oninput=()=>{set(+range.value);number.value=draft[key]};
    number.onchange=()=>{set(+number.value);number.value=draft[key]};
    label.append(range,number,out);label.show=show;show();return label;
  }
  let rows=[];const refreshNotes=()=>rows.forEach(r=>r.show?.());
  function toggle(title,small,on,change){
    const row=node("div","","toolRow"),text=node("div"),b=node("button","","switch");
    text.append(node("b",title),node("small",small));b.classList.toggle("on",on);
    b.setAttribute("role","switch");b.setAttribute("aria-checked",String(on));b.setAttribute("aria-label",title);
    b.onclick=()=>change(!on);row.append(text,b);return row;
  }
  function editor(){
    const {limits}=state,host=$("#gpuLines"),known=state.stock?.length;
    $("#gpuEditor").hidden=!draft||!limits;if(!draft||!limits)return;
    rows=[];
    const real=range=>range[0]<range[1];
    if(draft.points?.length){
      const row=node("div","","toolRow"),text=node("div"),b=node("button","Настроить заново","ghost");
      text.append(node("b","Кривая скопирована с карты"),node("small","Её сделала другая программа. Pulse повторит её точь-в-точь."));
      b.onclick=()=>{draft.points=[];editor();graph()};row.append(text,b);rows.push(row);
    }else{
      if(!radeon()){
        rows.push(toggle("Ограничить напряжение","Карта не поднимется выше: меньше нагрев и шум.",!!draft.cap,on=>{draft.cap=on?925:0;editor();graph()}));
        if(draft.cap)rows.push(line("Напряжение","cap",state.caps,5,"мВ"));
      }else if(real(limits.volts))rows.push(line("Напряжение","volts",limits.volts,5,"мВ к заводскому"));
      else rows.push(node("p","Драйвер AMD не даёт менять напряжение этой карты.","diskNote"));
      if(real(limits.core))rows.push(line("Частота ядра","core",coreRange(),5,"МГц",()=>known&&draft.cap?" = "+(clockAt(state.stock,draft.cap)+draft.core)+" на "+draft.cap+" мВ":" к заводской"));
    }
    if(real(limits.memory))rows.push(line("Частота памяти","memory",limits.memory,10,"МГц",v=>" = "+(limits.memoryClock+v)));
    if(real(limits.power))rows.push(line("Лимит мощности","power",limits.power,1,"%",v=>limits.watts?" = "+Math.round(limits.watts*v/100)+" Вт":""));
    host.replaceChildren(...rows);
    $("#gpuFans").hidden=!limits.fan;
    if(limits.fan){
      $("#gpuFanMode").querySelectorAll("button").forEach(b=>{const on=(b.dataset.v==="curve")===!!draft.fan;b.classList.toggle("on",on);b.setAttribute("aria-pressed",String(on))});
      $("#gpuFanCurve").style.display=$("#gpuFanText").style.display=draft.fan?"":"none";
      if(draft.fan)fans.set(parseCurve(draft.fan));
    }
    $("#gpuName").value=draft.name;
    $("#gpuDelete").hidden=!own(picked);
  }
  fans=curveEditor($("#gpuFanCurve"),[[40,30],[80,100]],{
    paint:pts=>{$("#gpuFanText").textContent=fmtCurve(pts)},
    send:()=>{draft.fan=fmtCurve(fans.pts)},
    now:()=>state?.temperature==null?null:[state.temperature,state.fan],
  });
  $("#gpuFanMode").querySelectorAll("button").forEach(b=>b.onclick=()=>{draft.fan=b.dataset.v==="curve"?draft.fan||"40:30 60:45 75:70 85:100":"";editor()});

  // ---- the whole page
  function who(){
    if(!state.on)return "Pulse ничего не меняет в видеокарте.";
    if(state.rival&&!state.first)return "Сейчас картой управляет "+state.rival+". Закройте его полностью, и управление перейдёт к Pulse.";
    if(state.blocked)return state.blocked;
    if(state.applied)return "Картой управляет Pulse: профиль «"+state.applied.name+"»."+(state.rival?" "+state.rival+" тоже открыт.":"");
    return "Выберите профиль ниже.";
  }
  function render(){
    const {limits}=state;
    $("#gpuSwitch").classList.toggle("on",state.on);$("#gpuSwitch").setAttribute("aria-checked",String(state.on));
    $("#gpuCard").textContent=state.card||"Видеокарта";
    $("#gpuWho").textContent=state.error||who();$("#gpuWho").classList.toggle("bad",!!(state.error||state.on&&state.blocked));
    $("#gpuRest").hidden=!limits;if(!limits)return;
    const live=state.live||{},value=(v,unit,digits=0)=>v==null?"—":v.toFixed(digits).replace(".",",")+" "+unit;
    $("#gpuLive").replaceChildren(...[["Ядро",value(live.clock,"МГц")],["Напряжение",value(live.volts,"В",3)],["Мощность",value(live.watts,"Вт")],["Температура",value(state.temperature,"°C")],["Кулеры",state.fan==null?"драйвер":state.fan+" %"]]
      .map(([title,text])=>{const d=node("div");d.append(node("small",title),node("b",text));return d}));
    $("#gpuOther").textContent=radeon()?"Afterburner / Adrenalin":"Другая программа";
    $("#gpuFirst").querySelectorAll("button").forEach(b=>{const on=(b.dataset.v==="pulse")===state.first;b.classList.toggle("on",on);b.setAttribute("aria-pressed",String(on))});
    const trial=state.trial;
    $("#gpuTrial").hidden=!trial;
    if(trial)$("#gpuTrialText").textContent="Профиль «"+trial.name+"» на пробе, ещё "+Math.ceil(trial.left/1000)+" с. Не нажмёте «Оставить» — настройки вернутся сами.";
    if(!draft)pick(all().some(p=>p.id===state.active)?state.active:"factory");
    tiles();graph();fans.paintNow();
  }
  $("#gpuSwitch").onclick=()=>post({type:"gpuOn",on:!state?.on});
  $("#gpuFirst").querySelectorAll("button").forEach(b=>b.onclick=()=>post({type:"gpuFirst",first:b.dataset.v==="pulse"}));
  $("#gpuKeep").onclick=()=>post({type:"gpuKeep"});
  $("#gpuBack").onclick=()=>post({type:"gpuCancel"});
  $("#gpuTry").textContent=TRIAL;
  $("#gpuTry").onclick=()=>{draft.name=$("#gpuName").value.trim();if(!draft.name){toast("Введите имя профиля",true);return $("#gpuName").focus()}post({type:"gpuTry",profile:draft})};
  $("#gpuName").oninput=e=>{draft.name=e.target.value};
  $("#gpuCopy").onclick=()=>post({type:"gpuCopy",name:$("#gpuName").value.trim()||"С карты"});
  $("#gpuDelete").onclick=()=>{post({type:"gpuDelete",id:picked});draft=null};
  addEventListener("resize",()=>{if(panel.classList.contains("on")&&state)graph()});

  const ask=()=>post({type:"gpu"});
  $('nav [data-page="gpu"]').addEventListener("click",()=>{ask();if(state)render()});
  let clock;
  function receive(m){
    const kept=state?.trial&&!m.trial&&m.active!==state.active;
    state=m;render();
    if(kept)pick(m.active); // a new profile has just been saved
    // The numbers move only while somebody looks at them.
    clearTimeout(clock);
    clock=setTimeout(function again(){if(!panel.classList.contains("on"))return;if(document.hidden)clock=setTimeout(again,1500);else ask()},m.trial?700:1500);
  }
  if(window.chrome?.webview)window.chrome.webview.addEventListener("message",({data:m})=>{if(m.type==="gpu")receive(m)});
  else{
    // A plain browser: #radeon shows the other kind of card.
    const curve=Array.from({length:127},(_,i)=>{const mv=450+i*6.25;return [Math.round(mv),Math.round(mv<700?210+(mv-450)*4:1210+(mv-700)*7-(mv-700)**2*.0045)]});
    const uv=(id,name,more)=>({id,name,cap:0,volts:0,core:0,memory:0,power:100,fan:"",points:[],...more});
    const mine=uv("g1","Как было",{points:[1],memory:3000}),names=["Лёгкий андервольт","Средний андервольт","Сильный андервольт"],amd=location.hash==="#radeon";
    state=amd?{on:true,first:false,active:"uv1",kept:["uv1"],profiles:[],rival:null,caps:[700,1200],card:"AMD Radeon RX 9070 XT",limits:{core:[-500,1000],memory:[-118,282],memoryClock:2518,power:[70,110],watts:null,fan:[15,100],volts:[-200,0]},
      presets:[uv("factory","Заводской"),uv("quiet","Тихий",{volts:-30,power:90,fan:"40:30 60:35 75:60 85:100"}),uv("max","Максимум",{memory:75,power:110,fan:"40:45 60:70 75:95 80:100"}),...[-30,-50,-75].map((volts,i)=>uv("uv"+(i+1),names[i],{volts}))],
      temperature:54,fan:null,live:{clock:2970,volts:1.05,watts:290},curve:[],stock:[]}
      :{on:true,first:false,active:"uv2",kept:["uv2"],profiles:[mine],rival:null,caps:[700,1200],card:"NVIDIA GeForce RTX 5070 Ti",limits:{core:[-1000,1000],memory:[-1000,3000],memoryClock:14001,power:[84,100],watts:300,fan:[30,100],volts:null},
      presets:[uv("factory","Заводской"),uv("quiet","Тихий",{cap:925,fan:"40:30 60:35 75:60 85:100"}),uv("balance","Баланс",{cap:975}),uv("max","Максимум",{memory:420,fan:"40:45 60:70 75:95 80:100"}),...[[975,75],[925,200],[900,300]].map(([cap,core],i)=>uv("uv"+(i+1),names[i],{cap,core}))],
      temperature:46,fan:34,live:{clock:2527,volts:.85,watts:182},curve,stock:curve,trial:{name:"Средний андервольт",left:14000}};
    state.applied=state.presets.find(p=>p.id===state.active);draft=structuredClone(state.applied);picked=state.active;
    if(!amd)state.curve=planned();
    editor();render();
  }
})();
