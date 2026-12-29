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
    if(p.points?.length){const top=shelf(p);parts.push(top?.[0]===state.stock?.at(-1)?.[0]&&top?"своя кривая до "+top[1]+" МГц":top?top[0]+" мВ, "+(guessed(top[0])?"≈ ":"")+top[1]+" МГц":"готовая кривая")}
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
    picked=id;draft=saved();fanCurve="";mark=-1;span=null;drag=null;
    editor();tiles();graph();
  }
  let shown=""; // the tiles as they are: made anew they would lose the focus and the pointer
  function tiles(){
    const groups=[["Готовые профили",state.presets||[]],["Мои профили",state.profiles]];
    const now=JSON.stringify([groups,picked,touched,state.applied?.id,state.stock?.length,state.guess]);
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
  // Another program may hide the upper part of the factory curve until Pulse has written once: that part is a guess.
  const guessed=mv=>state.guess!=null&&mv>=state.guess;
  function result(core){
    const {cap}=simple();
    if(!radeon()&&cap)return state.stock?.length?(guessed(cap)?" ≈ ":" = ")+(clockAt(state.stock,cap)+core)+" на "+cap+" мВ":", итог — после «Применить»";
    return state.limits.coreClock>0?" = "+(state.limits.coreClock+core)+(radeon()?"":" в бусте"):" к заводской";
  }
  // The curve of another program over the factory one.
  function copied(points){
    let last=state.stock?.[0]?.[1]||0;
    return (state.stock||[]).map(([mv,mhz],i)=>[mv,last=Math.max(last,mhz+Math.round((points[i]||0)/1000))]);
  }
  // Where it becomes flat: mV and MHz. Nothing while the factory curve is unknown.
  function shelf(p){
    const made=copied(p.points);
    return made.find(q=>q[1]===made.at(-1)[1]);
  }
  // A curve of another program in the terms of the sliders: where it becomes flat and the offset there.
  function simple(){
    const points=draft.points;if(!points?.length)return draft;
    const top=shelf(draft),drop=points.findIndex((d,i)=>i&&points[i+1]<d-500000); // the way Afterburner flattens a curve
    const at=top?state.stock.findIndex(p=>p[0]===top[0]):drop,mv=state.curve?.[at]?.[0],capped=mv>=state.caps[0]&&mv<=state.caps[1]&&at<points.length-1;
    return {...draft,cap:capped?mv:0,core:Math.round(points[capped?at:points.length-1]/1000)};
  }
  // The first change of the voltage or the clock makes it a curve of Pulse.
  const redraw=()=>{const {cap,core}=simple(),[low,high]=coreRange();Object.assign(draft,{cap,core:Math.min(Math.max(core,low),high),points:[]})};
  // The curve the profile makes, as `plan` in tuning.rs does it.
  function planned(){
    const stock=state.stock||[];
    if(draft.points?.length)return copied(draft.points);
    if(!stock.length)return [];
    if(radeon()){
      const volts=stock.map(p=>p[0]),low=Math.min(...volts),high=Math.max(...volts),top=stock.at(-1)[1]+draft.core;
      return stock.map(([mv,mhz],i)=>[mv+Math.round(draft.volts*(high===low?1:(mv-low)/(high-low))),i===stock.length-1?top:Math.min(mhz,top)]);
    }
    return copied(offsets());
  }
  // kHz over the factory clock for every point, as `plan` in tuning.rs makes them.
  function offsets(){
    const {points,cap,core}=draft,stock=state.stock;
    if(points?.length)return [...points];
    if(!cap)return stock.map((_,i)=>i?core*1000:0);
    const at=stock.slice(0,-2).reduce((best,p,i)=>Math.abs(p[0]-cap)<Math.abs(stock[best][0]-cap)?i:best,0);
    let last=0;
    const clocks=stock.map(([,mhz],i)=>last=Math.max(last,mhz+(i&&i<=at&&i>at-25?core:0)));
    return stock.map(([,mhz],i)=>(clocks[Math.min(i,at)]-mhz)*1000);
  }
  // What is asked for, point by point. The driver never lets a point be slower than the one before it, so the card may get more: `planned`.
  const asked=()=>offsets().map((v,i)=>[state.stock[i][0],state.stock[i][1]+Math.round(v/1000)]);

  // ---- the curve by hand, as in MSI Afterburner
  let mark=-1,span=null,drag=null; // the point in the field under the graph; first and last of several; what the mouse holds
  const byHand=()=>!!draft&&!radeon()&&state.stock?.length>2;
  const seenFrom=()=>Math.max(1,state.stock.findIndex(p=>p[0]>=700)); // the first point on the graph; the very first of the curve has no offset
  const several=()=>span?Array.from({length:span[1]-span[0]+1},(_,i)=>span[0]+i):[];
  // Moves these points by so many MHz from where they were in `base`. All of them keep their shape: the first that reaches the limit of the driver stops the others.
  // Down they go as far as in Afterburner, until the fastest of them is at the lowest clock of the card.
  function bend(base,list,mhz){
    const up=Math.max(0,Math.min(...list.map(i=>state.limits.core[1]*1000-base[i]))),down=Math.min(0,Math.min(...list.map(i=>(state.stock[0][1]-state.stock[i][1])*1000-base[i])));
    const by=Math.min(Math.max(mhz*1000,down),up),points=[...base];
    for(const i of list)points[i]+=by;
    use(points);
  }
  function use(points){
    Object.assign(draft,{cap:0,core:0,points:points.some(v=>v)?points:[]});
    editor();graph();
  }
  // Everything after the point stays at its clock: the card does not go above this voltage.
  function level(i){
    const base=offsets(),top=copied(base)[i][1];
    use(base.map((v,j)=>j>i?(top-state.stock[j][1])*1000:v));
  }
  const nudge=(whole,mhz)=>whole?bend(offsets(),offsets().map((_,i)=>i).slice(1),mhz):span?bend(offsets(),several(),mhz):mark>0&&bend(offsets(),[mark],mhz);
  function pointRow(){
    const row=$("#gpuPoint");row.hidden=!byHand();if(row.hidden)return;
    const last=state.stock.length;if(mark>=last||span&&span[1]>=last){mark=-1;span=null}
    const curve=asked(),on=mark>0,field=$("#gpuPointClock"),over=on?curve[mark][1]-state.stock[mark][1]:0;
    $("#gpuPointName").textContent=span?"Точки "+curve[span[0]][0]+"–"+curve[span[1]][0]+" мВ":on?curve[mark][0]+" мВ":"Выберите точку на графике";
    field.disabled=!on||!!span;if(field!==document.activeElement)field.value=on&&!span?curve[mark][1]:"";
    $("#gpuPointOver").textContent=on&&!span?signed(over)+" к заводской":"";
    $("#gpuPointLevel").disabled=!on||!!span||mark>last-3;
    $("#gpuPointReset").disabled=!offsets().some(v=>v);
  }
  $("#gpuPointClock").onchange=e=>{
    const now=asked()[mark][1],want=Math.round(+e.target.value);
    if(want>0)bend(offsets(),[mark],want-now);
    e.target.value=asked()[mark][1];
  };
  $("#gpuPointLevel").onclick=()=>level(mark);
  const straight=()=>{mark=-1;span=null;use([])};
  $("#gpuPointReset").onclick=straight;
  let scale;
  function graph(){
    pointRow();
    const svg=$("#gpuGraph"),lines=[["now",state.curve||[]],["stock",state.stock||[]],["wish",draft?planned():[]]].filter(l=>l[1].length>1);
    $("#gpuGraphBox").hidden=!lines.length;if(!lines.length||!$("#gpuEditor").open)return;
    const W=svg.clientWidth||900,H=400,L=48,R=14,T=12,B=26,all=lines.flatMap(l=>l[1]);
    const x0=radeon()?Math.floor(Math.min(...all.map(p=>p[0]))/50)*50:700,x1=Math.ceil(Math.max(...all.map(p=>p[0]))/50)*50;
    const seen=all.filter(p=>p[0]>=x0).map(p=>p[1]),low=byHand()?500:Math.floor(Math.min(...seen)/250)*250,most=Math.ceil((Math.max(...seen)+(byHand()?300:50))/250)*250; // room to pull a point up
    const y0=low,y1=drag?drag.y1:most; // the graph stands still under the mouse
    const X=mv=>L+(mv-x0)/(x1-x0)*(W-L-R),Y=mhz=>T+(1-(mhz-y0)/(y1-y0))*(H-T-B);
    scale={X,Y,y1,mv:x=>x0+(x-L)/(W-L-R)*(x1-x0),mhz:y=>y0+(1-(y-T)/(H-T-B))*(y1-y0)};
    svg.setAttribute("viewBox",`0 0 ${W} ${H}`);
    let g='<g class="grid">';
    // A line every 25 mV; over a wide range only every second one has room for its number.
    for(let mv=x0;mv<=x1;mv+=25)g+=`<line x1="${X(mv)}" x2="${X(mv)}" y1="${T}" y2="${H-B}"/>`+(mv%(x1-x0>300?50:25)?"":`<text x="${X(mv)}" y="${H-8}" text-anchor="middle">${mv}</text>`);
    for(let mhz=y0;mhz<=y1;mhz+=y1-y0>1500?500:250)g+=`<line x1="${L}" x2="${W-R}" y1="${Y(mhz)}" y2="${Y(mhz)}"/><text x="${L-8}" y="${Y(mhz)+3}" text-anchor="end">${mhz}</text>`;
    g+="</g>";
    const wanted=byHand()?asked():[],bent=wanted.some((p,i)=>i&&p[0]>=x0&&lines.at(-1)[1][i][1]>=y0&&p[1]<lines.at(-1)[1][i][1]);
    if(bent)lines.push(["ask",wanted]);
    for(const [name,points] of lines)g+=`<polyline class="${name}" points="${points.filter(p=>p[0]>=x0&&p[1]>=y0).map(p=>X(p[0])+","+Y(p[1])).join(" ")}"/>`;
    if(byHand()){
      const curve=wanted,size=Math.min(7,(W-L-R)/(curve.length-seenFrom())*.7);
      if(span&&drag?.from==null)g+=`<rect class="span" x="${X(curve[span[0]][0])-size}" y="${T}" width="${X(curve[span[1]][0])-X(curve[span[0]][0])+2*size}" height="${H-T-B}"/>`;
      if(drag?.from!=null)g+=`<rect class="span" x="${Math.min(drag.from,drag.to)}" y="${T}" width="${Math.abs(drag.to-drag.from)}" height="${H-T-B}"/>`;
      for(let i=seenFrom();i<curve.length;i++)if(curve[i][1]>=y0)g+=`<rect class="dot${span&&i>=span[0]&&i<=span[1]||i===mark?" on":""}" x="${X(curve[i][0])-size/2}" y="${Y(curve[i][1])-size/2}" width="${size}" height="${size}"/>`;
      if(mark>0){
        const [mv,mhz]=curve[mark],right=X(mv)>L+220,y=Y(Math.max(mhz,y0));
        g+=`<circle class="pt" cx="${X(mv)}" cy="${y}" r="6"/><text class="name" x="${X(mv)+(right?-12:12)}" y="${Math.max(y-14,T+12)}" text-anchor="${right?"end":"start"}">${mv} мВ · ${mhz} МГц · ${signed(mhz-state.stock[mark][1])}</text>`;
      }
    }
    svg.innerHTML=g;
    $("#gpuGraphHint").textContent=radeon()?"":!state.stock?.length?"Заводская кривая появится после первого «Применить».":state.guess==null?bent?"Точки — ваш запрос, линия — что сделает карта: ниже предыдущей точки она не опускается.":"":"От "+state.guess+" мВ заводская кривая примерная: на карте стоит другой профиль. Точная — после «Применить».";
  }
  const svg=$("#gpuGraph");
  const place=e=>{const r=svg.getBoundingClientRect();return [e.clientX-r.left,e.clientY-r.top]};
  // The point under the mouse, 0 when there is none.
  function under([x,y]){
    const curve=asked();let best=0,far=1/0;
    for(let i=seenFrom();i<curve.length;i++){const d=Math.abs(scale.X(curve[i][0])-x);if(d<far){far=d;best=i}}
    return far<=10&&Math.abs(scale.Y(curve[best][1])-y)<=16?best:0;
  }
  svg.addEventListener("pointerdown",e=>{
    if(!byHand()||e.button)return;
    const at=place(e),i=under(at),held=i&&span&&i>=span[0]&&i<=span[1];
    svg.setPointerCapture(e.pointerId);
    drag={y1:scale.y1,y:at[1]};
    if(!i){mark=-1;span=null;drag.from=drag.to=at[0]}
    else{
      mark=i;if(!held||e.shiftKey)span=null;
      const base=offsets();
      Object.assign(drag,{base,list:e.shiftKey?base.map((_,j)=>j).slice(1):held?several():[i]});
    }
    graph();
  });
  svg.addEventListener("pointermove",e=>{
    if(!byHand())return;
    const at=place(e);
    if(!drag){svg.style.cursor=under(at)?"ns-resize":"";return}
    if(drag.from!=null){drag.to=at[0];return gather()}
    const mhz=Math.round((scale.mhz(at[1])-scale.mhz(drag.y))/5)*5;
    if(drag.list&&mhz!==(drag.mhz||0)){drag.mhz=mhz;bend(drag.base,drag.list,mhz)}
  });
  // The points between the place the mouse was pressed at and the one it is over.
  function gather(){
    const [a,b]=[drag.from,drag.to].sort((a,b)=>a-b),inside=state.stock.map((p,i)=>[scale.X(p[0]),i]).filter(([x,i])=>i>=seenFrom()&&x>=a&&x<=b).map(p=>p[1]);
    span=inside.length>1?[inside[0],inside.at(-1)]:null;mark=inside.length===1?inside[0]:-1;
    graph();
  }
  const drop=()=>{if(drag){drag=null;graph()}};
  svg.addEventListener("pointerup",drop);svg.addEventListener("pointercancel",drop);
  svg.addEventListener("keydown",e=>{
    if(!byHand())return;
    const step={ArrowUp:1,ArrowDown:-1}[e.key],side={ArrowRight:1,ArrowLeft:-1}[e.key],first=seenFrom(),last=state.stock.length-1;
    if(step)nudge(e.shiftKey,step*(e.ctrlKey?10:1));
    else if(side){mark=mark<first?first:Math.min(Math.max(mark+side,first),last);span=null;graph()}
    else if(e.ctrlKey&&e.code==="KeyD")straight();
    else if(e.key==="Escape"){mark=-1;span=null;graph()}
    else if(e.key==="Enter"&&mark>0&&!span)$("#gpuPointClock").select();
    else return;
    e.preventDefault();
  });

  const coreRange=()=>[Math.max(state.limits.core[0],-500),Math.min(state.limits.core[1],500)];
  function line(title,key,[min,max],step,unit,note){
    const label=node("label",title,"gpuLine"),range=node("input"),number=node("input","","inp"),out=node("output");
    Object.assign(range,{type:"range",min,max,step,value:simple()[key]});Object.assign(number,{type:"number",min,max,step,value:simple()[key]});
    range.setAttribute("aria-label",title);
    const show=()=>{const now=simple()[key];range.value=now;if(number!==document.activeElement)number.value=now;range.style.setProperty("--p",(range.value-min)/(max-min||1)*100+"%");out.textContent=unit+(note?note(now):"")};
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
    const memory=radeon()&&heat.memory==null?"Драйвер AMD не отдаёт температуру памяти этой карты":"Температура видеопамяти";
    const list=[warm("Температура",state.temperature,83,"Средняя по чипу"),warm("Hot Spot",heat.spot,100,"Самая горячая точка чипа"),warm("Память",heat.memory,95,memory),
      ["Ядро",value(live.clock,"МГц")],["Напряжение",value(live.volts,"В",3)],["Мощность",value(live.watts,"Вт")],["Кулеры",state.fan==null?"Авто":state.fan+" %"]];
    const host=$("#gpuLive");
    if(!host.children.length)host.append(...list.map(([title,,,,note])=>{const d=node("div");d.title=note||"";d.append(node("small",title),node("b"));if(note)d.append(node("i"));return d}));
    list.forEach(([,text,t,hot,note],i)=>{
      const cell=host.children[i],b=cell.querySelector("b"),bar=cell.querySelector("i");
      if(b.textContent!==text)b.textContent=text;
      if(cell.title!==(note||""))cell.title=note||"";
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
    if(draft.points?.length&&state.stock?.length&&planned().at(-1)[1]<1250)return toast("Кривая слишком низко: поднимите хотя бы одну точку выше 1250 МГц",true);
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
    if(location.hash==="#hidden"){state.guess=856;state.applied=null;state.on=false;state.curve=copied(mine.points)} // under an undervolt of Afterburner
    heat=amd?{spot:71,memory:88}:{spot:57.4,memory:54};
    cells=[{taken:true,profile:mine},{taken:true,profile:null},{},{},{}];
    editor();render();
  }
})();
