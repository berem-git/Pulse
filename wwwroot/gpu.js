// «Видеокарта»: profiles, voltage and clock, fans. What is sent is checked again by the app.
(()=>{
  const panel=$("#gpu");
  let state,draft,picked="",fans;
  const node=(tag,text,cls)=>{const n=document.createElement(tag);n.textContent=text||"";if(cls)n.className=cls;return n};
  const signed=n=>(n>0?"+":n<0?"−":"")+Math.abs(n);
  const radeon=()=>!!state.limits?.volts;
  const all=()=>[...(state.presets||[]),...state.profiles];
  const own=id=>state.profiles.some(p=>p.id===id);

  // What the built-in profiles are for, in one line.
  const PURPOSE={factory:"Как задумал производитель",quiet:"Меньше шума, частота чуть ниже",balance:"Прохладнее, скорость почти та же",max:"Больше кадров, но громче и горячее",
    uv1:"Прохладнее, подходит большинству карт",uv2:"Холоднее и тише, держит не каждая карта",uv3:"Самый холодный, нужна удачная карта"};
  function hint(p){
    const parts=[];
    if(p.points?.length){const top=shelf(p);parts.push(top?top[0]+" мВ, "+top[1]+" МГц":"готовая кривая")}
    if(p.cap)parts.push("до "+p.cap+" мВ");
    if(p.volts)parts.push(signed(p.volts)+" мВ");
    if(p.core)parts.push("ядро "+signed(p.core));
    if(p.memory)parts.push("память "+signed(p.memory));
    if(p.power!==100)parts.push("мощность "+p.power+" %");
    if(p.fan)parts.push("свои обороты");
    return parts.join(" · ")||"без изменений";
  }
  // What the picked tile holds, under the name its copy would get.
  const saved=()=>{const p=structuredClone(all().find(p=>p.id===picked));if(p&&!own(picked))p.name=picked==="factory"?"Мой профиль":p.name+" (мой)";return p};
  let sent="",touched=false,fanCurve=""; // the draft that was applied last; a tile was pressed; the curve while «Драйвер» is chosen
  const edited=()=>JSON.stringify(draft)!==JSON.stringify(saved());
  // Nothing goes to the card before «Применить».
  function changed(){
    const edits=!!draft&&edited(),other=touched&&picked!==state.applied?.id;
    $("#gpuChanged").hidden=!draft||!edits&&!other;
    $("#gpuChangedText").textContent=(edits?"Настройки изменены, на карте их ещё нет.":"Включить «"+(all().find(p=>p.id===picked)?.name||"")+"»?");
  }
  function pick(id){
    if(!all().some(p=>p.id===id))return;
    picked=id;draft=saved();fanCurve="";
    editor();tiles();graph();
  }
  let shown=""; // the tiles as they are: made anew they would lose the focus and the pointer
  function tiles(){
    const groups=[["Готовые профили",state.presets||[]],["Мои профили",state.profiles]];
    const now=JSON.stringify([groups,picked,touched,state.applied?.id,state.stock?.length]);
    if(now===shown)return;
    shown=now;
    $("#gpuProfiles").replaceChildren(...groups.flatMap(([title,list],mine)=>{
      const head=node("div","","gpuHead"),grid=node("div","","gpuGrid");
      head.append(node("h3",title));
      if(mine){
        const button=(text,title,click)=>{const b=node("button",text,"ghost");b.title=title;b.onclick=click;head.append(b)};
        button("Сохранить с карты","Сделать профилем то, что сейчас стоит на карте",()=>post({type:"gpuCopy",name:"С карты"}));
        button(radeon()?"Импорт из Adrenalin":"Импорт из Afterburner",radeon()?"Выбрать файл, сохранённый в Adrenalin кнопкой «Экспорт профиля»":"Забрать профили, сохранённые в MSI Afterburner",()=>post({type:"gpuImport",radeon:radeon()}));
      }
      for(const p of list){
        const b=node("button","","gpuTile"),on=state.applied?.id===p.id;
        b.append(node("b",p.name));
        if(PURPOSE[p.id])b.append(node("span",PURPOSE[p.id]));
        if(PURPOSE[p.id]&&p.id!=="factory"||!PURPOSE[p.id])b.append(node("small",hint(p)));
        if(on||touched&&picked===p.id)b.append(node("em",on?"Включён":"Выбран"));
        b.classList.toggle("on",on);b.classList.toggle("picked",picked===p.id);b.setAttribute("aria-pressed",String(on));
        b.onclick=()=>{touched=true;pick(p.id)};
        if(mine){b.title="Удалить — правой кнопкой мыши";b.oncontextmenu=e=>{e.preventDefault();showMenu(p,e.clientX,e.clientY)}}
        grid.append(b);
      }
      if(!list.length)grid.append(node("p","Пока пусто. Измените любой профиль и нажмите «Применить»: он сохранится здесь.","gpuEmpty"));
      return [head,grid];
    }));
  }

  // ---- voltage and clock
  const clockAt=(curve,mv)=>curve.reduce((best,p)=>Math.abs(p[0]-mv)<Math.abs(best[0]-mv)?p:best)[1];
  // Another program may hide the upper part of the factory curve until Pulse has written once.
  const known=mv=>!!state.stock?.length&&mv<=state.stock.at(-1)[0]+4;
  function result(core){
    const {cap}=simple();
    if(!radeon()&&cap)return known(cap)?" = "+(clockAt(state.stock,cap)+core)+" на "+cap+" мВ":", итог — после «Применить»";
    return state.limits.coreClock>0?" = "+(state.limits.coreClock+core)+(radeon()?"":" в бусте"):" к заводской";
  }
  // The curve of another program over the factory one, as far as that one is known.
  function copied(points){
    const stock=state.stock||[];let last=0;
    const made=stock.map(([mv,mhz],i)=>[mv,last=Math.max(last,mhz+Math.round((points[i]||0)/1000))]),end=state.curve?.at(-1)?.[0];
    if(made.length&&end>made.at(-1)[0]&&points[made.length]<points[made.length-1])made.push([end,last]);
    return made;
  }
  // Where it becomes flat: mV and MHz. Nothing while a part of it is unknown.
  function shelf(p){
    const made=copied(p.points),top=made.at(-1);
    return top&&top[0]>=(state.curve?.at(-1)?.[0]||0)?made.find(q=>q[1]===top[1]):null;
  }
  // A curve of another program in the terms of the sliders: where it becomes flat and the offset there.
  function simple(){
    const points=draft.points;if(!points?.length)return draft;
    const top=shelf(draft),drop=points.findIndex((d,i)=>i&&points[i+1]<d-500000); // the way Afterburner flattens a curve
    const at=top?state.stock.findIndex(p=>p[0]===top[0]):drop,mv=state.curve?.[at]?.[0],capped=mv>=state.caps[0]&&mv<=state.caps[1]&&at<points.length-1;
    const [low,high]=coreRange();
    return {...draft,cap:capped?mv:0,core:Math.min(Math.max(Math.round(points[capped?at:points.length-1]/1000),low),high)};
  }
  // The first change of the voltage or the clock makes it a curve of Pulse.
  const redraw=()=>{Object.assign(draft,simple(),{points:[]})};
  // The curve the profile makes, as `plan` in tuning.rs does it.
  function planned(){
    const stock=state.stock||[];
    if(draft.points?.length)return copied(draft.points);
    if(!stock.length||!radeon()&&draft.cap&&!known(draft.cap))return [];
    if(radeon()){
      const volts=stock.map(p=>p[0]),low=Math.min(...volts),high=Math.max(...volts),top=stock.at(-1)[1]+draft.core;
      return stock.map(([mv,mhz],i)=>[mv+Math.round(draft.volts*(high===low?1:(mv-low)/(high-low))),i===stock.length-1?top:Math.min(mhz,top)]);
    }
    if(!draft.cap)return stock.map(([mv,mhz])=>[mv,mhz+draft.core]);
    const near=stock.reduce((best,p,i)=>Math.abs(p[0]-draft.cap)<Math.abs(stock[best][0]-draft.cap)?i:best,0);
    const top=stock[near][1]+draft.core;let last=0;
    const made=stock.map(([mv,mhz],i)=>[mv,last=Math.max(last,i>near?top:i>near-25?mhz+draft.core:mhz)]),end=state.curve?.at(-1)?.[0];
    if(end>made.at(-1)[0])made.push([end,top]);
    return made;
  }
  let scale;
  function graph(){
    const svg=$("#gpuGraph"),lines=[["now",state.curve||[]],["stock",state.stock||[]],["wish",draft?planned():[]]].filter(l=>l[1].length>1);
    $("#gpuGraphBox").hidden=!lines.length;if(!lines.length||!$("#gpuEditor").open)return;
    const W=svg.clientWidth||900,H=260,L=48,R=14,T=12,B=26,all=lines.flatMap(l=>l[1]);
    const x0=radeon()?Math.floor(Math.min(...all.map(p=>p[0]))/50)*50:700,x1=Math.ceil(Math.max(...all.map(p=>p[0]))/50)*50;
    const seen=all.filter(p=>p[0]>=x0).map(p=>p[1]),y0=Math.floor(Math.min(...seen)/250)*250,y1=Math.ceil((Math.max(...seen)+50)/250)*250;
    const X=mv=>L+(mv-x0)/(x1-x0)*(W-L-R),Y=mhz=>T+(1-(mhz-y0)/(y1-y0))*(H-T-B);
    scale={mv:x=>x0+(x-L)/(W-L-R)*(x1-x0),mhz:y=>y0+(1-(y-T)/(H-T-B))*(y1-y0)};
    svg.setAttribute("viewBox",`0 0 ${W} ${H}`);
    let g='<g class="grid">';
    // A line every 25 mV; over a wide range only every second one has room for its number.
    for(let mv=x0;mv<=x1;mv+=25)g+=`<line x1="${X(mv)}" x2="${X(mv)}" y1="${T}" y2="${H-B}"/>`+(mv%(x1-x0>300?50:25)?"":`<text x="${X(mv)}" y="${H-8}" text-anchor="middle">${mv}</text>`);
    for(let mhz=y0;mhz<=y1;mhz+=y1-y0>1500?500:250)g+=`<line x1="${L}" x2="${W-R}" y1="${Y(mhz)}" y2="${Y(mhz)}"/><text x="${L-8}" y="${Y(mhz)+3}" text-anchor="end">${mhz}</text>`;
    g+="</g>";
    for(const [name,points] of lines)g+=`<polyline class="${name}" points="${points.filter(p=>p[0]>=x0).map(p=>X(p[0])+","+Y(p[1])).join(" ")}"/>`;
    const cap=draft&&!radeon()&&simple().cap,wish=cap&&planned();
    if(wish?.length)g+=`<circle class="pt" cx="${X(cap)}" cy="${Y(clockAt(wish,cap))}" r="7"/>`;
    svg.innerHTML=g;
    $("#gpuGraphHint").textContent=radeon()?"":!state.stock?.length?"Заводская кривая появится после первого «Применить».":known(1200)?"Нажмите на график: это напряжение и частота, выше которых карта не пойдёт.":"Выше "+state.stock.at(-1)[0]+" мВ заводскую кривую скрывает другая программа. Целиком — после первого «Применить».";
  }
  const svg=$("#gpuGraph");
  function aim(e){
    if(!draft||radeon()||!state.stock?.length)return;
    const r=svg.getBoundingClientRect(),[least,most]=state.caps;
    draft.points=[];
    draft.cap=Math.floor(Math.min(Math.max(scale.mv(e.clientX-r.left),least),most,state.stock.at(-1)[0])/5)*5;
    const [low,high]=coreRange();
    draft.core=Math.min(Math.max(Math.round((scale.mhz(e.clientY-r.top)-clockAt(state.stock,draft.cap))/5)*5,low),high);
    editor();graph();
  }
  svg.addEventListener("pointerdown",e=>{svg.setPointerCapture(e.pointerId);aim(e)});
  svg.addEventListener("pointermove",e=>{if(e.buttons&1)aim(e)});

  const coreRange=()=>[Math.max(state.limits.core[0],-500),Math.min(state.limits.core[1],500)];
  function line(title,key,[min,max],step,unit,note){
    const label=node("label",title,"gpuLine"),range=node("input"),number=node("input","","inp"),out=node("output");
    Object.assign(range,{type:"range",min,max,step,value:simple()[key]});Object.assign(number,{type:"number",min,max,step,value:simple()[key]});
    range.setAttribute("aria-label",title);
    const show=()=>{range.style.setProperty("--p",(range.value-min)/(max-min||1)*100+"%");out.textContent=unit+(note?note(simple()[key]):"")};
    const set=v=>{if(key==="cap"||key==="core")redraw();draft[key]=Math.min(Math.max(Math.round(v)||0,min),max);range.value=draft[key];refreshNotes();graph();changed()};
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
    const {limits}=state,host=$("#gpuLines");
    $("#gpuEditor").hidden=!draft||!limits;if(!draft||!limits)return;
    rows=[];
    const real=range=>range[0]<range[1];
    if(!radeon()){
      const {cap}=simple();
      rows.push(toggle("Ограничить напряжение","Карта не поднимется выше: меньше нагрев и шум.",!!cap,on=>{redraw();draft.cap=on?925:0;editor();graph()}));
      if(cap)rows.push(line("Напряжение","cap",state.caps,5,"мВ"));
    }else if(real(limits.volts))rows.push(line("Напряжение","volts",limits.volts,5,"мВ",v=>state.stock?.length?" = "+(state.stock.at(-1)[0]+v)+" мВ":" к заводскому"));
    else rows.push(node("p","Драйвер AMD не даёт менять напряжение этой карты.","diskNote"));
    if(real(limits.core))rows.push(line("Частота ядра","core",coreRange(),5,"МГц",result));
    if(real(limits.memory))rows.push(line("Частота памяти","memory",limits.memory,10,"МГц",v=>" = "+(limits.memoryClock+v)));
    if(real(limits.power))rows.push(line("Лимит мощности","power",limits.power,1,"%",v=>limits.watts?" = "+Math.round(limits.watts*v/100)+" Вт":""));
    host.replaceChildren(...rows);
    $("#gpuFans").hidden=!limits.fan;
    if(limits.fan){
      $("#gpuFanMode").querySelectorAll("button").forEach(b=>{const on=(b.dataset.v==="curve")===!!draft.fan;b.classList.toggle("on",on);b.setAttribute("aria-pressed",String(on))});
      $("#gpuFanCurve").style.display=draft.fan?"":"none";
      $("#gpuFanPoints").hidden=!draft.fan;
      $("#gpuFanHint").textContent=draft.fan?"Точки можно двигать или вписать числами. Двойной щелчок по графику добавляет или убирает точку.":"Обороты выбирает драйвер.";
      if(draft.fan)fans.set(parseCurve(draft.fan));
    }
    $("#gpuName").value=draft.name;
    exporting();
    $("#gpuEditorOf").textContent="«"+(all().find(p=>p.id===picked)?.name||"")+"»: напряжение, частоты, мощность и кулеры";
    changed();
  }
  fans=curveEditor($("#gpuFanCurve"),[[40,30],[80,100]],{
    paint:numbers,
    send:()=>{draft.fan=fmtCurve(fans.pts);changed()},
    now:()=>state?.temperature==null?null:[state.temperature,state.fan],
  });
  // The same curve as numbers under the graph, the way Adrenalin shows it: the graph follows the fields and the fields follow the graph.
  // A temperature stays between its neighbours, as on the graph.
  function numbers(pts){
    const host=$("#gpuFanPoints");
    if(+host.dataset.n!==pts.length){
      const row=(title,at)=>[node("span",title),...pts.map((_,i)=>{
        const input=node("input","","inp");
        Object.assign(input,{type:"number",min:0,max:100});
        input.dataset.i=i;input.dataset.at=at;
        input.setAttribute("aria-label",title+", точка "+(i+1));
        input.oninput=()=>{
          if(input.value==="")return; // an emptied field is not a zero
          const pts=fans.pts,[low,high]=at?[0,100]:[i?pts[i-1][0]+1:0,i<pts.length-1?pts[i+1][0]-1:100];
          pts[i][at]=Math.min(Math.max(Math.round(+input.value)||0,low),high);
          draft.fan=fmtCurve(pts);fans.set(pts);changed();
        };
        input.onchange=()=>{input.value=fans.pts[i][at]};
        return input;
      })];
      host.dataset.n=pts.length;host.style.setProperty("--n",pts.length);
      host.replaceChildren(node("span"),...pts.map((_,i)=>node("b","P"+(i+1))),...row("Скорость, %",1),...row("Температура, °C",0));
    }
    // The field in the hand keeps what was typed until it is left.
    host.querySelectorAll("input").forEach(input=>{if(input!==document.activeElement)input.value=pts[input.dataset.i][input.dataset.at]});
  }
  $("#gpuFanMode").querySelectorAll("button").forEach(b=>b.onclick=()=>{fanCurve=draft.fan||fanCurve;draft.fan=b.dataset.v==="curve"?fanCurve||"40:30 60:45 75:70 85:100":"";editor()});

  // ---- the whole page
  const MODES={off:"Pulse только показывает датчики.",yield:"Пока открыт MSI Afterburner, NV-UV или AMD Adrenalin, картой управляют они.",first:"Pulse управляет картой, даже если открыта другая программа."};
  const mode=()=>!state.on?"off":state.first?"first":"yield";
  function who(){
    if(!state.on)return "Управление выключено. Чтобы включить, выберите профиль и нажмите «Применить».";
    if(state.rival&&!state.first)return "Сейчас картой управляет "+state.rival+". Закройте его полностью, и управление перейдёт к Pulse.";
    if(state.blocked)return state.blocked;
    if(state.applied)return "Включён профиль «"+state.applied.name+"»."+(state.rival?" "+state.rival+" тоже открыт.":"");
    return "Выберите профиль ниже.";
  }
  // «Мониторинг» reads what the driver does not give: the hot spot of RTX 50 is in the registers of the card.
  let heat={};
  const degrees=text=>{const v=parseFloat(String(text??"").replace(",","."));return v>0?v:null};
  function readings(){
    const live=state.live||{},value=(v,unit,digits=0)=>v==null?"—":v.toFixed(digits).replace(".",",")+" "+unit;
    const warm=(title,t,hot,note)=>[title,value(t,"°C"),t,hot,note];
    const list=[warm("Температура",state.temperature,83,"Средняя по чипу"),warm("Hot Spot",heat.spot,100,"Самая горячая точка чипа"),warm("Память",heat.memory,95,"Температура видеопамяти"),
      ["Ядро",value(live.clock,"МГц")],["Напряжение",value(live.volts,"В",3)],["Мощность",value(live.watts,"Вт")],["Кулеры",state.fan==null?"Авто":state.fan+" %"]];
    const host=$("#gpuLive");
    if(!host.children.length)host.append(...list.map(([title,,,,note])=>{const d=node("div");d.title=note||"";d.append(node("small",title),node("b"));if(note)d.append(node("i"));return d}));
    list.forEach(([,text,t,hot],i)=>{
      const cell=host.children[i],b=cell.querySelector("b"),bar=cell.querySelector("i");
      if(b.textContent!==text)b.textContent=text;
      if(bar){bar.style.setProperty("--p",Math.min(Math.max(((t||0)-20)/(hot+10-20)*100,0),100)+"%");bar.className=t>=hot?"bad":t>=hot-10?"warn":""}
    });
  }
  function render(){
    const {limits}=state;
    $("#gpuCard").textContent=state.card||"Видеокарта";
    $("#gpuWho").textContent=state.error||who();$("#gpuWho").classList.toggle("bad",!!(state.error||state.on&&state.blocked));
    $("#gpuRest").hidden=!limits;if(!limits)return;
    $("#gpuWho").classList.toggle("ok",!!state.applied&&!state.error&&!state.blocked);
    readings();
    $("#gpuMode").querySelectorAll("button").forEach(b=>{const on=b.dataset.v===mode();b.classList.toggle("on",on);b.setAttribute("aria-pressed",String(on))});
    $("#gpuModeHint").textContent=MODES[mode()];
    if(!draft)pick(all().some(p=>p.id===state.active)?state.active:"factory");
    tiles();graph();fans.paintNow();changed();
  }
  $("#gpuMode").querySelectorAll("button").forEach(b=>b.onclick=()=>{
    const on=b.dataset.v!=="off",first=b.dataset.v==="first";
    if(on&&first!==state.first)post({type:"gpuFirst",first});
    if(on!==state.on)post({type:"gpuOn",on});
  });
  $("#gpuApply").onclick=()=>{
    const edits=edited();
    if(edits){draft.name=$("#gpuName").value.trim();if(!draft.name){toast("Введите имя профиля",true);return $("#gpuName").focus()}}
    sent=JSON.stringify(draft);$("#gpuChanged").hidden=true;
    post(edits?{type:"gpuApply",profile:draft}:{type:"gpuUse",id:picked});
  };
  // Back to what is on the card.
  $("#gpuReset").onclick=()=>{touched=false;pick([state.applied?.id,state.active,"factory"].find(id=>all().some(p=>p.id===id)))};
  $("#gpuName").oninput=e=>{draft.name=e.target.value;changed()};
  // The right button on a profile of the user. The keyboard has a key for it as well.
  const menu=$("#gpuMenu");let target;
  function showMenu(p,x,y){
    target=p.id;
    menu.querySelector("strong").textContent=p.name;
    menu.querySelector("button").textContent=state.applied?.id===p.id?"Удалить и вернуть заводские":"Удалить";
    menu.showPopover();
    menu.style.left=Math.max(8,Math.min(x,innerWidth-menu.offsetWidth-8))+"px";
    menu.style.top=Math.max(8,Math.min(y,innerHeight-menu.offsetHeight-8))+"px";
    menu.querySelector("button").focus({preventScroll:true});
  }
  menu.querySelector("button").onclick=()=>{
    menu.hidePopover();
    post({type:"gpuDelete",id:target});
    state.profiles=state.profiles.filter(p=>p.id!==target);
    if(state.active===target)state.active="";
    if(picked===target){draft=null;touched=false}
    render();
  };
  // What is in the editor goes into another program, applied or not. Afterburner has five slots, Adrenalin a file.
  let cells=null,cell=0; // null: no Afterburner on this PC
  function exporting(){
    const amd=radeon(),held=cells?.[cell-1]?.taken;
    $("#gpuExportBox").hidden=!amd&&!cells;
    $("#gpuExportTitle").textContent=amd?"Сохранить для Adrenalin":"Сохранить в MSI Afterburner";
    $("#gpuExport").textContent=amd?"Выбрать файл":!cell?"Сохранить":held?"Заменить профиль "+cell:"Сохранить в профиль "+cell;
    $("#gpuExport").disabled=!amd&&!cell;
    $("#gpuExportHint").textContent=amd?"В Adrenalin сбросьте настройки на заводские, нажмите «Экспорт профиля» и выберите здесь этот файл. Pulse сделает рядом новый, его и импортируйте."
      :!cell?"Выберите профиль от 1 до 5.":"Afterburner должен быть закрыт. На карту настройки от этого не попадут.";
    $("#gpuSlots").replaceChildren(...(amd?[]:cells||[]).map(({taken,profile},i)=>{
      const b=node("button"),on=cell===i+1,text=taken?profile?hint(profile):"другие настройки":"пусто";
      b.append(node("span","Профиль "+(i+1)),node("small",text));
      b.classList.toggle("on",on);b.setAttribute("aria-pressed",String(on));
      b.onclick=()=>{cell=i+1;exporting();$("#gpuSlots").children[i].focus()};
      return b;
    }));
  }
  const askSlots=()=>{if(state?.limits&&!radeon()&&$("#gpuEditor").open)post({type:"gpuSlots"})};
  $("#gpuExport").onclick=()=>{
    const name=$("#gpuName").value.trim();if(!name){toast("Введите имя профиля",true);return $("#gpuName").focus()}
    post({type:"gpuExport",profile:{...draft,name},...(radeon()?{}:{slot:cell})});
  };
  $("main").addEventListener("scroll",()=>menu.hidePopover());
  $("#gpuEditor").addEventListener("toggle",()=>{if(state){graph();askSlots()}});
  addEventListener("resize",()=>{if(panel.classList.contains("on")&&state)graph()});

  const ask=()=>{post({type:"gpu"});post({type:"monitor",view:"Видеокарта"})};
  $('nav [data-page="gpu"]').addEventListener("click",()=>{ask();if(state)render();askSlots()});
  let clock;
  function receive(m){
    const done=!!sent&&state&&m.active!==state.active&&JSON.stringify(draft)===sent;
    state=m;
    if(done){sent="";touched=false;pick(m.active)} // a changed profile was saved under an id of its own
    render();
    // The numbers move only while somebody looks at them.
    clearTimeout(clock);
    clock=setTimeout(function again(){if(!panel.classList.contains("on"))return;if(document.hidden)clock=setTimeout(again,1500);else ask()},1500);
  }
  if(window.chrome?.webview)window.chrome.webview.addEventListener("message",({data:m})=>{
    if(m.type==="gpu")receive(m);
    if(m.type==="gpuSlots"){cells=m.slots;cell=0;if(state)exporting()}
    if(m.type==="monitor"&&state&&m.data){
      const cards=m.data.groups.filter(g=>g.title.startsWith("Видеокарта")),card=cards.find(g=>g.title.endsWith(state.card))||cards[0];
      const row=title=>degrees(card?.rows.find(r=>r.title===title)?.value);
      heat={spot:row("Hot Spot"),memory:row("Видеопамять")};
      if(panel.classList.contains("on")&&state.limits)readings();
    }
  });
  else{
    // A plain browser: #radeon shows the other kind of card.
    const curve=Array.from({length:127},(_,i)=>{const mv=450+i*6.25;return [Math.round(mv),Math.round(mv<700?210+(mv-450)*4:1210+(mv-700)*7-(mv-700)**2*.0045)]});
    const uv=(id,name,more)=>({id,name,cap:0,volts:0,core:0,memory:0,power:100,fan:"",points:[],...more});
    const mine=uv("g1","Afterburner 1",{points:curve.map((p,i)=>i?p[0]<=850?150000:-1786000:0),memory:3000}),names=["Лёгкий андервольт","Средний андервольт","Сильный андервольт"],amd=location.hash==="#radeon";
    state=amd?{on:true,first:false,active:"uv1",profiles:[],rival:null,caps:[700,1200],card:"AMD Radeon RX 9070 XT",limits:{core:[-500,1000],coreClock:0,memory:[-118,282],memoryClock:2518,power:[70,110],watts:null,fan:[15,100],volts:[-200,0]},
      presets:[uv("factory","Заводской"),uv("quiet","Тихий",{volts:-30,power:90,fan:"40:30 60:35 75:60 85:100"}),uv("max","Максимум",{memory:75,power:110,fan:"40:45 60:70 75:95 80:100"}),...[-30,-50,-75].map((volts,i)=>uv("uv"+(i+1),names[i],{volts}))],
      temperature:54,fan:null,live:{clock:2970,volts:1.05,watts:290},curve:[],stock:[]}
      :{on:true,first:false,active:"uv2",profiles:[mine],rival:null,caps:[700,1200],card:"NVIDIA GeForce RTX 5070 Ti",limits:{core:[-1000,1000],coreClock:2482,memory:[-1000,3000],memoryClock:14001,power:[84,100],watts:300,fan:[30,100],volts:null},
      presets:[uv("factory","Заводской"),uv("quiet","Тихий",{cap:925,fan:"40:30 60:35 75:60 85:100"}),uv("balance","Баланс",{cap:975}),uv("max","Максимум",{memory:420,fan:"40:45 60:70 75:95 80:100"}),...[[975,75],[925,200],[900,300]].map(([cap,core],i)=>uv("uv"+(i+1),names[i],{cap,core}))],
      temperature:46,fan:34,live:{clock:2527,volts:.85,watts:182},curve,stock:curve};
    state.applied=state.presets.find(p=>p.id===state.active);picked=state.active;draft=saved();
    if(!amd)state.curve=planned();
    if(location.hash==="#hidden")state.stock=curve.filter(p=>p[0]<=850); // under an undervolt of Afterburner
    heat=amd?{spot:71,memory:88}:{spot:57.4,memory:54};
    cells=[{taken:true,profile:mine},{taken:true,profile:null},{},{},{}];
    editor();render();
  }
})();
