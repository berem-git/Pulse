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
  const size=b=>b<1024?b+" Б":b<1048576?Math.ceil(b/1024)+" КБ":(b/1048576).toLocaleString("ru-RU",{maximumFractionDigits:1})+" МБ";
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
    if(host===outputs.systemInfo){
      $("#systemTime").textContent="Данные на "+new Date().toLocaleTimeString("ru-RU")+" · Выделите текст и нажмите Ctrl+C";
      systemReport=data.map(card=>[
        card.title,...Object.entries(card.fields).concat(card.timings||[]).map(([k,v])=>k+" — "+v),
        ...(card.modules||[]).map(m=>Object.entries(moduleFields).map(([key,title])=>title+" — "+m[key]).join(" | "))
      ].join("\n")).join("\n\n");
      $("#copySystem").disabled=!systemReport;
    }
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
      if(card.modules)block.append(node("p","VDD — питание памяти, VDDQ — линий данных, VPP — управляющих цепей. Тайминги, температура, напряжения и мощность считываются из HWiNFO с включённой общей памятью в момент открытия раздела. Прочерк означает, что данных нет.","sensorNote"));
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
    analyzing=true;$("#cleanFooter").hidden=true;$("#cleanScan").textContent="Остановить";read("cleanup");
  };
  const selected=()=>categories.filter(x=>x.checked);
  function total(){
    $("#cleanTotal").textContent="Выбрано · "+size(selected().reduce((n,x)=>n+x.bytes,0));
    $("#cleanRemove").disabled=!selected().length;
  }
  function renderClean(data){
    categories=data;
    const host=outputs.cleanup;host.replaceChildren();
    $("#cleanFooter").hidden=!data.length;
    if(!data.length)host.textContent="По выбранным условиям файлов нет. Попробуйте уменьшить срок или выбрать кеш за всё время.";
    for(const item of data){
      const row=node("div","","toolRow"),check=node("input"),btn=node("button","▸ "+item.category),list=node("div","","fileList");
      check.type="checkbox";check.setAttribute("aria-label",item.category);
      check.onchange=()=>{item.checked=check.checked;total()};
      btn.append(node("small",item.count.toLocaleString("ru-RU")+" файлов"));
      btn.onclick=()=>{
        if(list.childNodes.length)list.replaceChildren();
        else post({type:"cleanPage",category:item.category,offset:0});
      };
      item.list=list;
      row.append(check,btn,node("b",size(item.bytes)));host.append(row,list);
    }
    total();
  }
  $("#cleanRemove").onclick=()=>{
    $("#cleanRemove").disabled=$("#cleanScan").disabled=true;
    $("#cleanOptions").inert=outputs.cleanup.inert=true;
    post({type:"cleanRemove",categories:selected().map(x=>x.category)});
  };
  window.chrome?.webview?.addEventListener("message",({data:m})=>{
    if(m.type==="cleanPage"){
      const item=categories.find(x=>x.category===m.category);if(!item)return;
      item.list.querySelector("button")?.remove();
      for(const f of m.rows){
        const line=node("div","","studioLine");
        line.append(node("div",f.path),node("span",size(f.bytes)));item.list.append(line);
      }
      const offset=m.offset+m.rows.length;
      if(offset<item.count){
        const more=node("button","Показать ещё","ghost");
        more.onclick=()=>{more.disabled=true;post({type:"cleanPage",category:item.category,offset})};
        item.list.append(more);
      }
    }
    if(!Object.hasOwn(outputs,m.type))return;
    const host=outputs[m.type],refresh=$('[data-reload="'+m.type+'"]');
    if(refresh)refresh.disabled=false;
    if(m.type==="cleanup"){
      analyzing=false;$("#cleanScan").disabled=host.inert=$("#cleanOptions").inert=false;$("#cleanScan").textContent="Анализировать";
    }
    if(m.error){host.textContent=m.error;if(m.type==="systemInfo")$("#systemTime").textContent="Обновите данные";return}
    if(m.type==="startups"){startups=m.data;renderStartup()}
    else if(m.type==="cleanup")renderClean(m.data);
    else cards(host,m.data);
  });
})();
