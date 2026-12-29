(()=>{
  const node=(tag,text,cls)=>{
    const n=document.createElement(tag);n.textContent=text||"";if(cls)n.className=cls;return n;
  };
  const removal=$("#appRemoval"),rows=$("#appRows"),filter=$("#appFilter");
  let catalog, activeApp, leftovers=[], watchTimer, watching=false, deadline=0;
  // The tab «Удаление» of «Программы» is on the screen.
  const shown=()=>!removal.hidden && !!$("#programs.on");
  function watchRemoval(){
    clearTimeout(watchTimer);
    if(!watching || document.hidden || !shown())return;
    if(Date.now()>deadline){
      $("#appNotice").textContent="Если мастер завершил работу, нажмите «Проверить остатки».";
      return;
    }
    watchTimer=setTimeout(()=>{
      if(!removal.inert && shown() && !document.hidden)post({type:"appProbe"});
      watchRemoval();
    },2000);
  }
  document.addEventListener("visibilitychange",watchRemoval);
  document.querySelectorAll("nav button").forEach(b=>b.addEventListener("click",watchRemoval));
  function requestApps(type,index){
    removal.inert=true;
    $("#appNotice").textContent="Проверка…";
    post({type,index});
  }
  function showApps(){
    rows.replaceChildren();
    const query=filter.value.trim().toLowerCase();
    (activeApp?leftovers:catalog||[]).forEach((a,index)=>{
      if(!activeApp && ![a.name,a.vendor].some(s=>s.toLowerCase().includes(query)))return;
      const row=node("div","","toolRow"), text=node("div");
      text.append(node("b",activeApp?a.path:a.name),node("small",activeApp?
        (a.registryEntry?"Ключ реестра · копия .reg перед удалением":"Папка со всем содержимым"):
        [a.vendor,a.version,a.user?"Мой профиль":"Все пользователи"].filter(Boolean).join(" · ")));
      row.append(text);
      if(activeApp){
        const button=node("button",a.registryEntry?"Удалить ключ…":"В корзину…","ghost danger");
        button.onclick=()=>requestApps("appRemoveItem",index);
        row.append(button);
      }else{
        const windows=node("button","В Windows ↗","openWindows");
        windows.onclick=()=>requestApps("appWindows",index);
        if(a.direct){
          const direct=node("button","Удалить…","ghost");
          direct.onclick=()=>requestApps("appUninstall",index);
          row.append(direct);
        }else text.append(node("small","Доступно удаление через Windows"));
        row.append(windows);
      }
      rows.append(row);
    });
    if(!activeApp && catalog && !rows.childElementCount)rows.textContent="Программ не найдено";
  }
  for(const b of $("#appTabs").children)b.addEventListener("click",()=>{if(shown() && !catalog)requestApps("appResume");watchRemoval()});
  filter.oninput=showApps;
  $("#appRefresh").onclick=()=>requestApps("appList");
  $("#appInspect").onclick=()=>requestApps("appInspect");
  window.chrome?.webview?.addEventListener("message",({data:m})=>{
    if(m.type!=="appRemoval")return;
    removal.inert=false;
    catalog=m.apps;activeApp=m.active;leftovers=m.items;
    if(m.watching&&!watching)deadline=Date.now()+15*60*1000;
    watching=!!m.watching;
    watchRemoval();
    filter.hidden=!!activeApp;
    $("#appTarget").textContent=activeApp||"";
    $("#appInspect").hidden=!activeApp;
    $("#appRefresh").textContent=activeApp?"К списку":"Обновить";
    $("#appNotice").textContent=m.status;
    showApps();
  });
  const outputs={health:$("#healthData"),startups:$("#startData"),cleanup:$("#cleanData")};
  const size=b=>b<1024?b+" Б":b<1048576?Math.ceil(b/1024)+" КБ":b<1073741824?(b/1048576).toLocaleString("ru-RU",{maximumFractionDigits:1})+" МБ":(b/1073741824).toLocaleString("ru-RU",{maximumFractionDigits:2})+" ГБ";
  let startups=[], analyzing=false, categories=[];
  function read(type){
    outputs[type].textContent="Загрузка…";
    const refresh=$('[data-reload="'+type+'"]');
    if(refresh)refresh.disabled=true;
    post(type==="cleanup"?{type,days:+$("#tempAge").value,oldCacheOnly:$("#cacheAge").value==="old"}:{type});
  }
  $('#appTabs [data-tab="startups"]').addEventListener("click",()=>read("startups"));
  document.querySelectorAll("[data-reload]").forEach(b=>b.onclick=()=>read(b.dataset.reload));
  $("#driveHealth").ontoggle=e=>{if(e.target.open)read("health")};
  let liveTimer,justOpened=false; // a page just opened shows old values: its fresh ones are there half a second later
  function watchSystem(){
    clearTimeout(liveTimer);
    if(!document.hidden && $("#systemInfo.on"))liveTimer=setTimeout(askMonitor,justOpened?500:2000);
    justOpened=false;
  }
  // «Мониторинг»: the page asks every two seconds, as often as the sensors are read; nobody asks — nothing is read for it.
  // Only the sensors of the open page are read.
  const askMonitor=()=>post({type:"monitor",view:monitorView,charts:chartsCard.open?picked():[]});
  const monitorHost=$("#monitorData");
  // Graphs of the last ten minutes, for the rows picked by a click on their tiles. Pulse keeps the past of every reading it takes for this page
  // or for a game and sends it for these rows only. A row is known as "title of its device|its own title". Nothing picked yet: the two main temperatures.
  const SPAN=600,chartsCard=$("#monitorCharts"),chartGrid=chartsCard.querySelector(".chartGrid"),charts=new Map();
  let charted=JSON.parse(localStorage.getItem("monitorCharts")||"null");
  const picked=()=>charted||(lastMonitor?.groups||[]).filter(g=>/^(Процессор|Видеокарта) · /.test(g.title)&&g.rows.some(r=>r.title==="Температура")).map(g=>g.title+"|Температура");
  chartsCard.open=localStorage.getItem("monitorChartsFolded")!=="1";
  chartsCard.ontoggle=()=>{
    localStorage.setItem("monitorChartsFolded",chartsCard.open?"0":"1");
    if(chartsCard.open&&lastMonitor)askMonitor(); // folded, their past is not sent
  };
  function toggleChart(key){
    const now=picked();
    charted=now.includes(key)?now.filter(k=>k!==key):[...now,key];
    localStorage.setItem("monitorCharts",JSON.stringify(charted));
    if(now.length<charted.length)chartsCard.open=true;
    renderMonitor(lastMonitor);
    justOpened=true;askMonitor();
  }
  // A step of the scale that gives about four lines: 1, 2 or 5 of some power of ten.
  const nice=range=>{const raw=range/4,power=10**Math.floor(Math.log10(raw)),part=raw/power;return (part<=1?1:part<=2?2:part<=5?5:10)*power};
  const plain=(v,digits)=>v.toFixed(digits).replace(".",",").replace("-","−");
  const leftOf=t=>(t+SPAN)/SPAN*100;
  function chartOf(key){
    let c=charts.get(key);
    if(c)return c;
    const [device,title]=key.split("|"),root=node("div","","chart"),head=node("header"),name=node("span",title),value=node("b");
    const plot=node("div","","plot"),ticks=node("div","","ticks"),axis=node("div","","axis");
    name.append(node("small"," · "+device));
    head.append(name,value);
    plot.innerHTML='<svg viewBox="0 -4 600 108" preserveAspectRatio="none" aria-hidden="true"><g></g><path class="gap"/><path class="area"/><path class="line"/></svg><i class="dot"></i><i class="cross" hidden></i><div class="tip" hidden></div>';
    plot.prepend(ticks);plot.tabIndex=0;plot.ariaLabel="График: "+title+". Стрелки влево и вправо показывают значения.";
    axis.append(node("span","10 минут назад"),node("span","5 минут"),node("span","сейчас"));
    root.append(head,plot,axis);
    c={root,value,plot,ticks,points:[],at:-1,aim:null};
    const nearest=t=>c.points.reduce((best,p,i)=>best<0||Math.abs(p[0]-t)<Math.abs(c.points[best][0]-t)?i:best,-1);
    // The value under the pointer or, from the keyboard, at the point the arrows have reached.
    c.show=()=>{
      const i=c.aim===null?Math.min(c.at,c.points.length-1):nearest(c.aim),cross=plot.querySelector(".cross"),tip=plot.querySelector(".tip");
      cross.hidden=tip.hidden=i<0;
      if(i<0)return;
      const [t,v]=c.points[i],left=leftOf(t);
      tip.replaceChildren(node("b",plain(v,c.digits)+c.unit),node("span",new Date(Date.now()+t*1000).toLocaleTimeString("ru-RU")));
      tip.style.top=v>c.middle?"84%":"16%"; // in the half the point is not in
      cross.style.left=tip.style.left=left+"%";tip.dataset.side=left<12?"left":left>88?"right":"";
    };
    plot.onpointermove=e=>{const box=plot.getBoundingClientRect();c.aim=(e.clientX-box.left)/box.width*SPAN-SPAN;c.show()};
    plot.onpointerleave=plot.onblur=()=>{c.aim=null;c.at=-1;c.show()};
    plot.onfocus=()=>{c.at=c.points.length-1;c.show()};
    plot.onkeydown=e=>{
      const step={ArrowLeft:-1,ArrowRight:1}[e.key];
      if(!step)return;
      e.preventDefault();c.aim=null;
      const last=c.points.length-1,from=c.at<0?last:Math.min(c.at,last);
      c.at=Math.max(Math.min(from+step,last),0);c.show();
    };
    charts.set(key,c);
    return c;
  }
  function drawChart(c,row){
    const pts=c.points=row.past||[],[grid,gap,area,line]=c.plot.querySelector("svg").children,dot=c.plot.querySelector(".dot");
    // As many digits as the tile shows.
    c.digits=Math.max(...[row.value,row.min,row.max].map(text=>(text.match(/,(\d+)/)||["",""])[1].length));
    c.unit=(row.max.match(/ \D+$/)||[""])[0];
    c.value.textContent=row.value;
    dot.hidden=!pts.length||pts.at(-1)[0]<-15;
    if(!pts.length){grid.replaceChildren();c.ticks.replaceChildren();for(const path of [gap,area,line])path.setAttribute("d","");c.show();return}
    let lo=Math.min(...pts.map(p=>p[1])),hi=Math.max(...pts.map(p=>p[1]));
    // Not closer than this, or the trembling of a sensor by 0,2 °C fills the whole graph.
    const least=[" °C"," %"," Вт"].includes(c.unit)?10:Math.abs(hi)*.05||1;
    if(hi-lo<least){
      let low=(lo+hi-least)/2;
      if(c.unit===" %")low=Math.min(low,100-least);
      if(lo>=0)low=Math.max(low,0);
      lo=low;hi=low+least;
    }
    const step=nice(hi-lo),digits=Math.max(0,-Math.floor(Math.log10(step))),marks=[];
    lo=Math.floor(lo/step)*step;hi=Math.ceil(hi/step)*step;
    c.middle=(lo+hi)/2;
    // The picture is 600 wide and 100 high, stretched over the plot; the numbers and the dot are text beside it, so they stay sharp.
    const x=t=>(leftOf(t)*6).toFixed(1),y=v=>(100-(v-lo)/(hi-lo)*100).toFixed(1),top=v=>(+y(v)+4)/1.08+"%";
    for(let v=lo;v<hi+step/2;v+=step)marks.push(v);
    grid.innerHTML=marks.map(v=>'<line x2="600" y1="'+y(v)+'" y2="'+y(v)+'"/>').join("");
    c.ticks.replaceChildren(...marks.map(v=>{const mark=node("span",plain(v,digits));mark.style.top=top(v);return mark}));
    // A pause in the readings (Pulse was in the tray, the PC slept): dashes from the last value to the next one.
    const runs=[];
    for(const p of pts){const run=runs.at(-1);if(run&&p[0]-run.at(-1)[0]<=15)run.push(p);else runs.push([p])}
    const path=run=>run.map((p,i)=>(i?"L":"M")+x(p[0])+" "+y(p[1])).join("");
    line.setAttribute("d",runs.map(run=>path(run)+(run.length<2?"h.1":"")).join(""));
    area.setAttribute("d",runs.filter(run=>run.length>1).map(run=>path(run)+"L"+x(run.at(-1)[0])+" 100L"+x(run[0][0])+" 100Z").join(""));
    gap.setAttribute("d",runs.slice(1).map((run,i)=>path([runs[i].at(-1),run[0]])).join(""));
    dot.style.left=leftOf(pts.at(-1)[0])+"%";dot.style.top=top(pts.at(-1)[1]);
    c.show();
  }
  // `present`: the rows that have a tile on the open page.
  function drawCharts(m,present){
    chartsCard.hidden=!present.size;
    $("#systemInfo").style.setProperty("--light",lightColor());
    if(!chartsCard.open)return;
    const rows=new Map(m.groups.flatMap(g=>g.rows.filter(r=>!r.fold).map(r=>[g.title+"|"+r.title,r])));
    const keys=picked().filter(key=>present.has(key)&&rows.has(key));
    for(const [key,c] of charts)if(!keys.includes(key)){c.root.remove();charts.delete(key)}
    keys.forEach((key,i)=>{
      const c=chartOf(key);
      if(chartGrid.children[i]!==c.root)chartGrid.insertBefore(c.root,chartGrid.children[i]||null);
      drawChart(c,rows.get(key));
    });
  }
  // What the overview shows of a device, in this order; its own page has everything.
  const mainRows={
    "Процессор":{"Температура":"Температура","Загрузка":"Загрузка","Напряжение ядер (Vcore)":"Vcore","Напряжение ядер (Vcore), примерно":"Vcore, примерно","Запрошенное напряжение (VID)":"VID","Частота P-ядер":"P-ядра","Частота E-ядер":"E-ядра","Частота ядер":"Ядра","Частота Ring/LLC (кэш L3)":"Ring","Мощность всего процессора":"Мощность"},
    "Видеокарта":{"Температура":"Температура","Hot Spot":"Hot Spot","Видеопамять":"Память","Загрузка":"Загрузка","Мощность":"Мощность","Частота ядра":"Частота ядра","Частота видеопамяти":"Частота памяти","Занято видеопамяти":"Занято памяти"},
    "Память":{"Загрузка":"Загрузка","Частота":"Частота","Температура DIMMA1":"DIMMA1","Температура DIMMA2":"DIMMA2","Температура DIMMB1":"DIMMB1","Температура DIMMB2":"DIMMB2"},
    "Плата":{"Мосфеты (VRM)":"Мосфеты","Чипсет":"Чипсет","Сокет":"Сокет","Плата":"Плата"}
  };
  // The other ones on the page of a device.
  const shortNames={"Мощность только ядер":"Мощность ядер","Напряжение ядра":"Напряжение","Заполнение видеопамяти":"Заполнение","Контроллер памяти (VDD2)":"VDD2","Напряжение ядер (Vcore)":"Vcore","Напряжение ядер (Vcore), примерно":"Vcore, примерно"};
  // Set in the BIOS: they do not move, so a minimum and a maximum would only repeat them.
  const fixedRows=["Лимит PL1","Лимит PL2","Лимит тока (IccMax)","Офсет ядер"];
  // Not shown at the user's wish.
  const hiddenRows=["Самый занятый поток","Самое горячее ядро","Офсет кольца","Офсет L2 E-ядер","Офсет SA","AC Load Line","DC Load Line"];
  // The lists worth showing.
  const shownFolds=["Частота по ядрам","Причины сброса частоты"];
  const number=text=>text.replace(/ \D+$/,""),range=r=>r.min===r.max?r.max:number(r.min)+" – "+r.max;
  let monitorView="Обзор",lastMonitor;
  const openFolds=new Set();
  // Where a temperature turns red, yellow is ten degrees earlier; the others at 85.
  const hotAt={"Hot Spot":100,"Видеопамять":95,"Мосфеты (VRM)":100};
  function bar(r){
    const n=parseFloat(r.value.replace(",",".")),heat=r.value.endsWith("°C"),hot=hotAt[r.from||r.title]||85;
    if(!heat&&!r.top&&!r.value.endsWith("%"))return [];
    const i=node("i");
    i.style.setProperty("--p",Math.min(Math.max(heat?(n-20)/(hot-10)*100:r.top?n/r.top*100:n||0,0),100)+"%");
    i.className=!heat?"load":n>=hot?"bad":n>=hot-10?"warn":"";
    return [i];
  }
  // «cls»: "" with the minimum and maximum, "main" with them in the tooltip, "fixed" without.
  function tiles(rows,cls=""){
    const host=node("div","","tiles "+cls),n=rows.length;
    // Full rows on a wide page and on a narrow one.
    host.style.setProperty("--wide",n<=8?n:Math.min(Math.ceil(n/2),8));host.style.setProperty("--narrow",n<=4?n:n<=8?Math.ceil(n/2):4);
    for(const r of rows){
      const tile=node("div");
      tile.append(node("small",r.title),node("b",r.value),...(cls==="fixed"?[]:bar(r)));
      tile.title=cls==="main"?"мин – макс: "+range(r):r.from||r.title;
      if(!cls)tile.append(node("em",r.min===r.max?"":range(r)));
      if(cls!=="fixed"&&r.key&&!r.fold)tile.dataset.key=r.key;
      host.append(tile);
    }
    return host;
  }
  function monitorCard(title,...parts){
    const card=node("div","","card");
    card.append(node("h3",title),...parts);
    return card;
  }
  const stack=(cls,...cards)=>{const host=node("div","",cls);host.append(...cards);return host};
  // One shape for everything: live rows, settings under their own headings and the folded lists.
  function monitorDevices(groups){
    const of=kind=>groups.filter(g=>g.kind===kind),simple=(kind,view)=>of(kind).map(g=>({view,name:g.name,folds:g.folds,all:g.rows,
      rows:g.rows.filter(r=>!r.fold&&!fixedRows.includes(r.title)&&!hiddenRows.includes(r.title)),settings:[{title:"Лимиты и настройки BIOS",rows:g.rows.filter(r=>fixedRows.includes(r.title))}]}));
    const own=name=>of("Оперативная память").find(g=>g.name===name)?.rows||[],slots=of("Планка"),timings=own("тайминги");
    const clock=timings.filter(r=>r.title==="Частота");
    // The modules are normally set alike: one figure then, otherwise one per slot.
    const volts=["VDD","VDDQ","VPP"].flatMap(title=>{
      const found=slots.flatMap(g=>g.rows.filter(r=>r.title===title+" (заданное)").map(r=>({...r,title:title+" "+g.name})));
      return found.length&&found.every(r=>r.value===found[0].value)?[{...found[0],title}]:found;
    }).concat(timings.filter(r=>r.title==="VDDQ TX"));
    const memory={view:"Память",name:slots.map(g=>g.name).join(" + "),folds:[],all:[],rows:[...own("загрузка"),...clock,...slots.flatMap(g=>g.rows.filter(r=>r.title==="Температура").map(r=>({...r,title:"Температура "+g.name})))],
      settings:[{title:"Тайминги",rows:timings.filter(r=>!r.fold&&r.title!=="Частота"&&r.title!=="VDDQ TX")},...[...new Set(timings.map(r=>r.fold))].filter(Boolean).map(title=>({title,rows:timings.filter(r=>r.fold===title)})),{title:"Заданные напряжения",rows:volts}]};
    // The board's chip measures Vcore, but it is looked for next to the VID.
    const processors=simple("Процессор","Процессор"),vcore=of("Материнская плата").flatMap(g=>g.rows.filter(r=>r.title.startsWith("Напряжение ядер (Vcore)"))).slice(0,1);
    for(const d of processors){const at=d.rows.findIndex(r=>r.title==="Запрошенное напряжение (VID)");d.rows.splice(at<0?d.rows.length:at,0,...vcore);d.errors=of("Ошибки Windows").flatMap(g=>g.rows)}
    return [...processors,...simple("Видеокарта","Видеокарта"),...(memory.rows.length?[memory]:[]),...simple("Материнская плата","Плата")];
  }
  const mainOf=d=>Object.entries(mainRows[d.view]).flatMap(([from,title])=>d.rows.filter(r=>r.title===from).map(r=>({...r,title,from})));
  const devicesOf=groups=>monitorDevices(groups.map(g=>{const [kind,...name]=g.title.split(" · ");return {...g,kind,name:name.join(" · "),rows:g.rows.map(r=>({...r,key:g.title+"|"+r.title}))}}))
    .map(d=>["Процессор","Видеокарта"].includes(d.view)?d:{...d,rows:d.rows.map(r=>({...r,key:null}))}); // no graphs for the memory and the board, the owner's wish
  function overview(devices){
    const cards=devices.map(d=>{
      return monitorCard(d.view,node("p",d.name),tiles(mainOf(d),"main"));
    });
    for(const card of cards){
      const more=node("button","Подробнее ›");
      more.dataset.view=card.querySelector("h3").textContent;card.querySelector("h3").after(more);
    }
    return stack("device",...cards);
  }
  // The same tiles for «Процессор».
  window.mainTiles=(groups,view)=>{
    const d=devicesOf(groups).find(d=>d.view===view);
    return d&&{name:d.name,tiles:tiles([...mainOf(d),...d.settings.flatMap(s=>["Офсет ядер","Лимит тока (IccMax)"].flatMap((title,i)=>s.rows.filter(r=>r.title===title).map(r=>({...r,title:["Офсет","Лимит тока"][i]}))))],"main")};
  };
  function devicePage(d){
    const is=unit=>r=>r.value.endsWith(unit)||r.max.endsWith(unit),fan=is("об/мин"),heat=is("°C"),short=mainRows[d.view];
    const rows=d.rows.map(r=>({...r,from:r.title,title:short[r.title]||shortNames[r.title]||r.title}));
    const section=(title,rows)=>rows.length?[monitorCard(title,tiles(rows))]:[];
    const page=node("div","","device");
    if(d.view==="Плата"){
      page.append(node("p",d.name),...section("Температуры",rows.filter(heat)),...section("Кулеры",rows.filter(fan)),...section("Напряжения",rows.filter(r=>!heat(r)&&!fan(r))));
      return page;
    }
    // In the order of the overview, what it does not have goes last.
    const place=r=>{const at=Object.keys(short).indexOf(r.from);return at<0?99:at};
    page.append(monitorCard(d.view,node("p",d.name),tiles(rows.sort((a,b)=>place(a)-place(b)))));
    const small=[...d.settings,{title:"Ошибки железа (WHEA)",rows:d.errors||[]}].filter(s=>s.rows.length).map(s=>{
      const card=monitorCard(s.title,tiles(s.rows,"fixed"));
      card.style.flex=s.rows.length+" 1 "+Math.max(s.rows.length*125,260)+"px";
      return card;
    });
    if(small.length)page.append(stack("row",...small));
    const folds=shownFolds.flatMap(title=>d.folds.filter(f=>f.title===title));
    if(folds.length){
      const card=monitorCard("Частота по ядрам");
      for(const {title,value} of folds){
        // The bar of a core: how far it is from the fastest clock any core of its kind, P or E, has had. The reasons are words, their bar is none.
        const own=d.all.filter(r=>r.fold===title),top=kind=>Math.max(...own.filter(r=>r.title[0]===kind).map(r=>parseFloat(r.max)))||0;
        const list=tiles(own.map(r=>({...r,top:top(r.title[0]),title:r.title.replace(/^([PE])-core /,"$1-ядро ").replace(/^Core /,"Ядро ")})));
        if(title==="Частота по ядрам"){card.append(list);continue}
        const more=node("details"),summary=node("summary",title);
        summary.append(node("b",value));
        more.dataset.group=title;more.open=openFolds.has(title);
        more.append(summary,list);
        card.append(more);
      }
      page.append(card);
    }
    return page;
  }
  function renderMonitor(m){
    lastMonitor=m;
    if(monitorView==="В играх"){if(m.overlay)showOverlay(m.overlay);return}
    if(!m.groups.length){monitorHost.textContent="Чтение датчиков…";return}
    const devices=devicesOf(m.groups);
    const shown=devices.filter(d=>d.view===monitorView),fresh=node("div");
    if(monitorView==="Обзор")fresh.append(overview(devices));
    else fresh.append(...shown.map(devicePage));
    if(!fresh.querySelector(".card"))fresh.textContent="Чтение датчиков…";
    const pickable=[...fresh.querySelectorAll("[data-key]")],keys=picked();
    for(const tile of pickable){tile.role="button";tile.tabIndex=0;tile.ariaPressed=String(keys.includes(tile.dataset.key))}
    drawCharts(m,new Set(pickable.map(tile=>tile.dataset.key)));
    // Same rows: change only what differs, so a text selection and opened lists survive.
    const names=host=>[...host.querySelectorAll("h3,small,span,summary")].map(n=>n.firstChild?.data).join("|")+host.querySelectorAll("i").length,old=monitorHost.firstElementChild;
    if(old && old.dataset.view===monitorView && names(old)===names(fresh)){
      const now=fresh.querySelectorAll("b,i,em,.tiles>div");
      old.querySelectorAll("b,i,em,.tiles>div").forEach((n,i)=>{
        if(n.tagName==="DIV"){n.title=now[i].title;n.ariaPressed=now[i].ariaPressed;return}
        if(n.textContent!==now[i].textContent)n.textContent=now[i].textContent;
        n.className=now[i].className;
        if(n.tagName==="I")n.style.cssText=now[i].style.cssText;
      });
      return;
    }
    fresh.dataset.view=monitorView;
    monitorHost.replaceChildren(fresh);
  }
  function showMonitor(view){
    monitorView=view;
    // «В играх» has settings instead of readings, overlay.js fills it.
    const games=view==="В играх";
    $("#gameOverlay").hidden=!games;monitorHost.hidden=$("#monitorReset").hidden=games;
    if(games)chartsCard.hidden=true;
    for(const b of $("#monitorViews").children){b.classList.toggle("on",b.dataset.view===view);b.setAttribute("aria-pressed",String(b.dataset.view===view))}
    if(lastMonitor)renderMonitor(lastMonitor);
    justOpened=true;askMonitor();
    $("main").scrollTop=0;
  }
  $("#monitorViews").onclick=e=>{if(e.target.dataset.view)showMonitor(e.target.dataset.view)};
  monitorHost.onclick=e=>{if(e.target.dataset.view&&e.target.tagName==="BUTTON"){showMonitor(e.target.dataset.view);$("#monitorViews .on").focus();return}
    const tile=e.target.closest("[data-key]");
    if(tile&&getSelection().isCollapsed)toggleChart(tile.dataset.key); // text of a tile can be selected: that is no click
  };
  monitorHost.onkeydown=e=>{if(e.target.dataset.key&&(e.key==="Enter"||e.key===" ")){e.preventDefault();toggleChart(e.target.dataset.key)}};
  monitorHost.addEventListener("toggle",e=>{if(e.target.isConnected)openFolds[e.target.open?"add":"delete"](e.target.dataset.group)},true);
  $("#monitorReset").onclick=()=>post({type:"monitorReset"});
  document.addEventListener("visibilitychange",watchSystem);
  document.querySelectorAll("nav button").forEach(b=>b.addEventListener("click",watchSystem));
  $('nav [data-page="systemInfo"]').addEventListener("click",()=>{justOpened=true;askMonitor()});
  function cards(host,data){
    host.replaceChildren();
    if(!data.length)host.textContent="Нет доступных данных";
    for(const card of data){
      const block=node("div","","card");
      block.append(node("h3",card.title));
      for(const [label,value] of Object.entries(card.fields)){
        const line=node("div","","studioLine");
        line.append(node("span",label),node("b",value));
        block.append(line);
      }
      host.append(block);
    }
  }
  function renderStartup(){
    const host=outputs.startups,query=$("#startFilter").value.trim().toLowerCase();
    host.replaceChildren();
    $("#startCount").textContent="Включено "+startups.filter(x=>x.enabled).length+" из "+startups.length;
    const kinds={StartupFolder:"Папка автозагрузки",App:"Приложение из Магазина",Task:"Задача Планировщика"};
    const found=startups.filter(x=>(x.name+" "+x.command).toLowerCase().includes(query)).sort((a,b)=>!!a.when-!!b.when); // those of the schedule go last
    for(const [i,entry] of found.entries()){
      if(!i||!entry.when!==!found[i-1].when)host.append(node("h2",entry.when?"По расписанию и событиям":"Вместе с Windows"));
      const row=node("div","","toolRow"),body=node("div"),toggle=node("button","","switch"+(entry.enabled?" on":""));
      const own=entry.group==="Task"&&!entry.editable;
      const title=node("b",entry.name);
      if(entry.missing)title.append(node("span","Файл не найден","tag warn"));
      body.append(title,node("small",[entry.when,entry.scope,kinds[entry.group]||entry.group,own&&"меняется в «Настройках Pulse»"].filter(Boolean).join(" · ")));
      if(entry.command){const command=node("small",entry.command,"command");command.title=entry.command;body.append(command)}
      toggle.setAttribute("aria-label",entry.name);toggle.setAttribute("aria-pressed",entry.enabled);
      toggle.disabled=!entry.editable;
      toggle.onclick=()=>{toggle.disabled=true;post({type:"startupToggle",entry})};
      row.append(body);
      if(entry.editable&&entry.group!=="App"){ // an app of the Store goes only with the app
        const remove=node("button","Удалить","remove");
        remove.setAttribute("aria-label","Удалить "+entry.name+" из автозагрузки");
        remove.onclick=()=>post({type:"startupRemove",entry});
        row.append(remove);
      }
      row.append(toggle);host.append(row);
    }
    if(!host.childNodes.length)host.textContent="Ничего не найдено";
  }
  $("#startFilter").oninput=renderStartup;
  $("#cleanOptions").onchange=()=>{
    $("#cleanFooter").hidden=true;
    outputs.cleanup.textContent="Нажмите «Анализировать», чтобы проверить файлы с новыми фильтрами.";
  };
  $("#cleanScan").onclick=()=>{
    if(analyzing)return post({type:"cleanStop"});
    $("#cleanOptions").inert=true;
    $("#cleanResult").textContent="";
    analyzing=true;$("#cleanFooter").hidden=true;$("#cleanScan").textContent="Остановить";read("cleanup");
  };
  const selected=()=>categories.filter(x=>x.checked);
  const slow=()=>selected().some(x=>x.id==="winsxs")?" · WinSxS займёт несколько минут":"";
  function total(){
    $("#cleanTotal").textContent="Выбрано · "+size(selected().reduce((n,x)=>n+x.bytes,0));
    $("#cleanRemove").disabled=!selected().length;
  }
  function renderClean({data,result,keep}){
    // Declined in the dialog: the ticks stay as they were.
    const before=keep&&!result?selected().map(x=>x.id):[];
    categories=data;
    const host=outputs.cleanup;host.replaceChildren();
    $("#cleanFooter").hidden=!data.length;
    for(const item of data){
      item.checked=keep?before.includes(item.id):item.ticked;
      const row=node("div","","toolRow"),check=node("input"),list=node("div","","fileList");
      const label=node(item.files?"button":"div",(item.files?"▸ ":"")+item.category);
      check.type="checkbox";check.checked=item.checked;check.setAttribute("aria-label",item.category);
      check.onchange=()=>{item.checked=check.checked;total()};
      label.append(node("small",[item.count===null?"":item.count.toLocaleString("ru-RU")+(item.id==="bin"?" объектов":" файлов"),item.note].filter(Boolean).join(" · ")));
      if(item.files)label.onclick=()=>{
        if(list.childNodes.length)list.replaceChildren();
        else post({type:"cleanPage",id:item.id,offset:0});
      };
      item.list=list;
      row.append(check,label,node("b",item.bytes===null?"—":size(item.bytes)));host.append(row,list);
    }
    $("#cleanResult").textContent=!result?"":[(result.stopped?"Остановлено. ":"")+"Освобождено "+size(result.freed),
      "Удалено файлов "+result.deleted.toLocaleString("ru-RU"),
      result.skipped?"Занято программами или изменилось "+result.skipped.toLocaleString("ru-RU"):"",...result.notes].filter(Boolean).join(" · ");
    total();
  }
  $("#cleanRemove").onclick=()=>{
    $("#cleanRemove").disabled=$("#cleanScan").disabled=true;
    $("#cleanOptions").inert=outputs.cleanup.inert=true;
    $("#cleanResult").textContent="Очистка…"+slow();
    post({type:"cleanRemove",ids:selected().map(x=>x.id)});
  };
  window.chrome?.webview?.addEventListener("message",({data:m})=>{
    if(m.type==="cleanProgress")$("#cleanResult").textContent="Очистка… Файлов "+m.files.toLocaleString("ru-RU")+" · "+size(m.bytes)+slow();
    if(m.type==="cleanPage"){
      const item=categories.find(x=>x.id===m.id);if(!item)return;
      item.list.querySelector("button")?.remove();
      for(const f of m.rows){
        const line=node("div","","studioLine");
        line.append(node("div",f.path),node("span",size(f.bytes)));item.list.append(line);
      }
      const offset=m.offset+m.rows.length;
      if(offset<item.count){
        const more=node("button","Показать ещё","ghost");
        more.onclick=()=>{more.disabled=true;post({type:"cleanPage",id:item.id,offset})};
        item.list.append(more);
      }
    }
    if(m.type==="monitor"){
      if(m.data)renderMonitor(m.data);
      watchSystem();
      return;
    }
    if(!Object.hasOwn(outputs,m.type))return;
    const host=outputs[m.type],refresh=$('[data-reload="'+m.type+'"]');
    if(refresh)refresh.disabled=false;
    if(m.type==="cleanup"){
      analyzing=false;$("#cleanScan").disabled=host.inert=$("#cleanOptions").inert=false;$("#cleanScan").textContent="Анализировать";
    }
    if(m.error){host.textContent=m.error;return}
    if(m.type==="startups"){startups=m.data;renderStartup()}
    else if(m.type==="cleanup")renderClean(m);
    else cards(host,m.data);
  });
})();
