(()=>{
  const node=(tag,text,cls)=>{
    const n=document.createElement(tag);n.textContent=text||"";if(cls)n.className=cls;return n;
  };
  const removal=$("#appRemoval"),rows=$("#appRows"),filter=$("#appFilter");
  let catalog, activeApp, leftovers=[], watchTimer, watching=false, deadline=0;
  function watchRemoval(){
    clearTimeout(watchTimer);
    if(!watching || document.hidden || !removal.open || !$("#cleanup.on"))return;
    if(Date.now()>deadline){
      $("#appNotice").textContent="Если мастер завершил работу, нажмите «Проверить остатки».";
      return;
    }
    watchTimer=setTimeout(()=>{
      if(!removal.inert && removal.open && !document.hidden && $("#cleanup.on"))post({type:"appProbe"});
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
  removal.ontoggle=()=>{if(removal.open && !catalog)requestApps("appResume");watchRemoval()};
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
  const outputs={systemInfo:$("#systemData"),health:$("#healthData"),startups:$("#startData"),cleanup:$("#cleanData")};
  const size=b=>b<1024?b+" Б":b<1048576?Math.ceil(b/1024)+" КБ":b<1073741824?(b/1048576).toLocaleString("ru-RU",{maximumFractionDigits:1})+" МБ":(b/1073741824).toLocaleString("ru-RU",{maximumFractionDigits:2})+" ГБ";
  let startups=[], analyzing=false, categories=[];
  function read(type){
    if(type==="systemInfo"){
      $("#copySystem").disabled=true;
      $("#systemTime").textContent="Чтение характеристик…";
    }
    outputs[type].textContent="Загрузка…";
    const refresh=$('[data-reload="'+type+'"]');
    if(refresh)refresh.disabled=true;
    post(type==="cleanup"?{type,days:+$("#tempAge").value,oldCacheOnly:$("#cacheAge").value==="old"}:{type});
  }
  for(const type of ["systemInfo","startups"]) $('nav [data-page="'+type+'"]').addEventListener("click",()=>read(type));
  document.querySelectorAll("[data-reload]").forEach(b=>b.onclick=()=>read(b.dataset.reload));
  $("#driveHealth").ontoggle=e=>{if(e.target.open)read("health")};
  const moduleFields={slot:"Слот",capacity:"Объём",type:"Тип",speed:"Скорость",manufacturer:"Производитель",model:"Модель",voltage:"По SMBIOS",vdd:"VDD",vddq:"VDDQ",vpp:"VPP",temperature:"Температура",power:"Мощность"};
  function memoryTable(modules){
    const table=node("table","","ramTable");
    const labels=table.createTHead().insertRow();
    for(const title of Object.values(moduleFields))labels.append(node("th",title));
    const body=table.createTBody();
    for(const module of modules){
      const row=body.insertRow();
      for(const [key,title] of Object.entries(moduleFields)){
        const cell=row.insertCell();
        cell.dataset.label=title;
        cell.textContent=module[key];
      }
    }
    return table;
  }
  let systemReport="";
  // Sensor values of the open System section: the next request goes a second after the answer, none when the section is left.
  let liveTimer,justOpened=false; // a page just opened shows old values: its fresh ones are there half a second later
  function watchSystem(){
    clearTimeout(liveTimer);
    if(!document.hidden && $("#systemInfo.on"))liveTimer=setTimeout(()=>monitoring()?askMonitor():post({type:"systemLive"}),!monitoring()?1000:justOpened?500:2000);
    justOpened=false;
  }
  // «Мониторинг»: the page asks every two seconds, as often as the sensors are read; nobody asks — nothing is read for it.
  // Only the sensors of the open page are read.
  const askMonitor=()=>post({type:"monitor",view:monitorView});
  const monitoring=()=>$("#systemInfo").classList.contains("monitoring"),monitorHost=$("#monitorData");
  // What the overview shows of a device, in this order; its own page has everything.
  const mainRows={
    "Процессор":{"Температура":"Температура","Загрузка":"Загрузка","Напряжение ядер (Vcore)":"Vcore","Запрошенное напряжение (VID)":"VID","Частота P-ядер":"P-ядра","Частота E-ядер":"E-ядра","Частота ядер":"Ядра","Частота Ring/LLC (кэш L3)":"Ring","Мощность всего процессора":"Мощность"},
    "Видеокарта":{"Температура":"Температура","Hot Spot":"Hot Spot","Видеопамять":"Память","Загрузка":"Загрузка","Мощность":"Мощность","Частота ядра":"Частота ядра","Частота видеопамяти":"Частота памяти","Занято видеопамяти":"Занято памяти"},
    "Память":{"Загрузка":"Загрузка","Частота":"Частота","Температура DIMMA1":"DIMMA1","Температура DIMMA2":"DIMMA2","Температура DIMMB1":"DIMMB1","Температура DIMMB2":"DIMMB2"},
    "Плата":{"Мосфеты (VRM)":"Мосфеты","Чипсет":"Чипсет","Сокет":"Сокет","Плата":"Плата"}
  };
  // The other ones on the page of a device.
  const shortNames={"Мощность только ядер":"Мощность ядер","Напряжение ядра":"Напряжение","Заполнение видеопамяти":"Заполнение","Контроллер памяти (VDD2)":"VDD2","Напряжение ядер (Vcore)":"Vcore"};
  // Set in the BIOS: they do not move, so a minimum and a maximum would only repeat them.
  const fixedRows=["Лимит PL1","Лимит PL2","Лимит тока (IccMax)","Офсет ядер"];
  // Not shown at the user's wish; RivaTuner still gets them.
  const hiddenRows=["Самый занятый поток","Самое горячее ядро","Офсет кольца","Офсет L2 E-ядер","Офсет SA","AC Load Line","DC Load Line"];
  // The lists worth showing; the other per-core readings go to RivaTuner only.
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
    const processors=simple("Процессор","Процессор"),vcore=of("Материнская плата").flatMap(g=>g.rows.filter(r=>r.title==="Напряжение ядер (Vcore)")).slice(0,1);
    for(const d of processors){const at=d.rows.findIndex(r=>r.title==="Запрошенное напряжение (VID)");d.rows.splice(at<0?d.rows.length:at,0,...vcore);d.errors=of("Ошибки Windows").flatMap(g=>g.rows)}
    return [...processors,...simple("Видеокарта","Видеокарта"),...(memory.rows.length?[memory]:[]),...simple("Материнская плата","Плата")];
  }
  const mainOf=d=>Object.entries(mainRows[d.view]).flatMap(([from,title])=>d.rows.filter(r=>r.title===from).map(r=>({...r,title,from})));
  const devicesOf=groups=>monitorDevices(groups.map(g=>{const [kind,...name]=g.title.split(" · ");return {...g,kind,name:name.join(" · ")}}));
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
    return d&&{name:d.name,tiles:tiles([...mainOf(d),...d.settings.flatMap(s=>s.rows.filter(r=>r.title==="Офсет ядер").map(r=>({...r,title:"Офсет"})))],"main")};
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
    const toggle=$("#monitorFeed"),status=$("#monitorStatus");
    toggle.classList.toggle("on",m.on);toggle.setAttribute("aria-checked",String(m.on));
    if(status.textContent!==m.status)status.textContent=m.status;
    status.className="monitorOnly "+(m.sharing?"live":m.on?"wait":"");
    if(!m.groups.length){monitorHost.textContent="Чтение датчиков…";return}
    const devices=devicesOf(m.groups);
    const shown=devices.filter(d=>d.view===monitorView),fresh=node("div");
    if(monitorView==="Обзор")fresh.append(overview(devices));
    else fresh.append(...shown.map(devicePage));
    if(!fresh.querySelector(".card"))fresh.textContent="Чтение датчиков…";
    // Same rows: change only what differs, so a text selection and opened lists survive.
    const names=host=>[...host.querySelectorAll("h3,small,span,summary")].map(n=>n.firstChild?.data).join("|")+host.querySelectorAll("i").length,old=monitorHost.firstElementChild;
    if(old && old.dataset.view===monitorView && names(old)===names(fresh)){
      const now=fresh.querySelectorAll("b,i,em,.tiles>div");
      old.querySelectorAll("b,i,em,.tiles>div").forEach((n,i)=>{
        if(n.tagName==="DIV"){n.title=now[i].title;return}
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
    for(const b of $("#monitorViews").children){b.classList.toggle("on",b.dataset.view===view);b.setAttribute("aria-pressed",String(b.dataset.view===view))}
    if(lastMonitor)renderMonitor(lastMonitor);
    justOpened=true;askMonitor();
    $("main").scrollTop=0;
  }
  $("#monitorViews").onclick=e=>{if(e.target.dataset.view)showMonitor(e.target.dataset.view)};
  monitorHost.onclick=e=>{if(e.target.dataset.view&&e.target.tagName==="BUTTON"){showMonitor(e.target.dataset.view);$("#monitorViews .on").focus()}};
  monitorHost.addEventListener("toggle",e=>{if(e.target.isConnected)openFolds[e.target.open?"add":"delete"](e.target.dataset.group)},true);
  $("#systemTabs").onclick=e=>{
    const view=e.target.dataset.view;if(!view)return;
    $("#systemInfo").classList.toggle("monitoring",view==="monitor");
    for(const b of $("#systemTabs").children){b.classList.toggle("on",b===e.target);b.setAttribute("aria-pressed",String(b===e.target))}
    $("#systemData").hidden=view==="monitor";monitorHost.hidden=view!=="monitor";
    if(view==="monitor"){justOpened=true;askMonitor()}else watchSystem();
  };
  $("#monitorFeed").onclick=e=>{
    const on=!e.currentTarget.classList.contains("on");
    e.currentTarget.classList.toggle("on",on);e.currentTarget.setAttribute("aria-checked",String(on));
    post({type:"monitorFeed",on});
  };
  $("#monitorReset").onclick=()=>post({type:"monitorReset"});
  document.addEventListener("visibilitychange",watchSystem);
  document.querySelectorAll("nav button").forEach(b=>b.addEventListener("click",watchSystem));
  // Changes only the values that differ: the rest of the section keeps its text selection.
  function updateSystem(data){
    const host=outputs.systemInfo;
    if(!host.querySelector(".card"))return; // being reloaded
    const fresh=node("div");
    cards(fresh,data);
    const values=fresh.querySelectorAll("b,td");
    host.querySelectorAll("b,td").forEach((n,i)=>{if(values[i] && n.textContent!==values[i].textContent)n.textContent=values[i].textContent});
    describeSystem(data);
  }
  function describeSystem(data){
    $("#systemTime").textContent="Данные на "+new Date().toLocaleTimeString("ru-RU")+" · Выделите текст и нажмите Ctrl+C";
    systemReport=data.map(card=>[
      card.title,...Object.entries(card.fields).concat(card.timings||[]).map(([k,v])=>k+" — "+v),
      ...(card.modules||[]).map(m=>Object.entries(moduleFields).map(([key,title])=>title+" — "+m[key]).join(" | "))
    ].join("\n")).join("\n\n");
    $("#copySystem").disabled=!systemReport;
  }
  $("#copySystem").onclick=async()=>{
    try{
      await navigator.clipboard.writeText(systemReport);
      toast("Характеристики скопированы");
    }catch{
      const selection=getSelection();
      selection.selectAllChildren(outputs.systemInfo);
      if(document.execCommand("copy"))toast("Характеристики скопированы");
      else toast("Текст выделен. Нажмите Ctrl+C");
    }
  };
  function cards(host,data){
    host.replaceChildren();
    if(host===outputs.systemInfo)describeSystem(data);
    if(!data.length)host.textContent="Нет доступных данных";
    for(const card of data){
      const block=node("div","","card"+(card.modules?" wide ramCard":""));
      block.append(node("h3",card.title));
      const values=card.modules?node("div","","ramSummary"):block;
      if(card.modules)block.append(values);
      for(const [label,value] of Object.entries(card.fields)){
        const line=node("div","","studioLine");
        line.append(node("span",label),node("b",value));
        values.append(line);
      }
      if(card.timings){
        const timings=node("div","","ramSummary timings");
        for(const [label,value] of card.timings){
          const line=node("div","","studioLine");
          line.append(node("span",label),node("b",value));
          timings.append(line);
        }
        block.append(node("h4","Тайминги и частота"),timings);
      }
      if(card.modules?.length)block.append(memoryTable(card.modules));
      if(card.modules)block.append(node("p","VDD — питание памяти, VDDQ — линий данных, VPP — управляющих цепей. Показания обновляются, пока открыт этот раздел. Мощность приблизительная: чип питания планки измеряет ток с шагом 0,125 А. Измеренные напряжения есть только при запущенном HWiNFO, Pulse показывает заданные. Прочерк означает, что данных нет.","sensorNote"));
      host.append(block);
    }
  }
  function renderStartup(){
    const host=outputs.startups,query=$("#startFilter").value.trim().toLowerCase();
    host.replaceChildren();
    $("#startCount").textContent="Включено "+startups.filter(x=>x.enabled).length+" из "+startups.length;
    for(const entry of startups.filter(x=>x.name.toLowerCase().includes(query))){
      const row=node("div","","toolRow"),body=node("div"),toggle=node("button","","switch"+(entry.enabled?" on":""));
      body.append(node("b",entry.name),node("small",entry.scope+" · "+(entry.group==="StartupFolder"?"Папка автозагрузки":entry.group)));
      toggle.setAttribute("aria-label",entry.name);toggle.setAttribute("aria-pressed",entry.enabled);
      toggle.disabled=!entry.editable;
      toggle.onclick=()=>{toggle.disabled=true;post({type:"startupToggle",entry})};
      row.append(body,toggle);host.append(row);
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
    if(m.type==="systemLive"){
      if(m.data)updateSystem(m.data);
      watchSystem();
      return;
    }
    if(!Object.hasOwn(outputs,m.type))return;
    const host=outputs[m.type],refresh=$('[data-reload="'+m.type+'"]');
    if(refresh)refresh.disabled=false;
    if(m.type==="cleanup"){
      analyzing=false;$("#cleanScan").disabled=host.inert=$("#cleanOptions").inert=false;$("#cleanScan").textContent="Анализировать";
    }
    if(m.error){host.textContent=m.error;if(m.type==="systemInfo")$("#systemTime").textContent="Обновите данные";return}
    if(m.type==="startups"){startups=m.data;renderStartup()}
    else if(m.type==="cleanup")renderClean(m);
    else{
      cards(host,m.data);
      if(m.type==="systemInfo")watchSystem();
    }
  });
})();
