(()=>{
  const panel=$("#look"),tabs=$("#lookTabs"),host=$("#lookBody"),GITHUB="https://raw.githubusercontent.com/ramensoftware/";
  const SETS="Готовые образы",WALLS="Живые обои",CURSORS="Курсор";
  let state,view=SETS;
  // winget: what it found, what it does now, and the updates the user does not want.
  let programs,busy="";const skipped=new Set();
  function node(tag,text,cls){
    const n=document.createElement(tag);n.textContent=text||"";if(cls)n.className=cls;return n;
  }
  function button(label,action,cls="ghost"){
    const b=node("button",label,cls);b.onclick=action;return b;
  }
  function send(type,more){
    panel.inert=true;$("#lookStatus").replaceChildren(loading("Применяю…"));
    post({type,...more});
  }
  // A picture of the authors: a path in the repositories of Windhawk or a whole address. Without the network the text stays.
  function picture(path){
    const img=node("img");
    img.referrerPolicy="no-referrer"; // imgur refuses pages it does not know
    img.loading="lazy";img.alt="";img.onerror=()=>img.remove();
    img.src=/^(https:|cursors)\//.test(path)?path:GITHUB+path.split("/").map(encodeURIComponent).join("/");
    return img;
  }
  // "#rrggbb" instead of a picture is a folder of that colour.
  function tile(title,path,on,action){
    const b=node("button","","lookTile"),frame=node("i"),color=path.split("/").pop();
    if(color[0]==="#"){const f=node("span","","lookFolder");f.style.setProperty("--folder",color);frame.append(f)}
    else frame.append(picture(path));
    b.append(frame,node("b",title));
    b.classList.toggle("on",on);b.setAttribute("aria-pressed",String(on));b.onclick=action;
    return b;
  }
  function pick(mod,setting,value,change){
    if(mod.pictures){
      const grid=node("div","",mod.preview==="strips"?"lookGrid lookStrips":"lookGrid");
      for(const [id,title,file] of setting.options)grid.append(tile(title,mod.pictures+file,id===value,()=>change(id)));
      return grid;
    }
    const label=node("label",setting.title,"lookLine"),select=node("select","","inp");
    for(const [id,title] of setting.options)select.add(new Option(title,id));
    if(value!=null&&!setting.options.some(o=>o[0]===value))select.add(new Option("Своё значение",value));
    select.value=value??setting.options[0][0];select.onchange=()=>change(select.value);
    label.append(select);return label;
  }
  function range(setting,value,change,preview){
    const label=node("label",setting.title,"lookLine"),input=node("input"),out=node("output");
    Object.assign(input,{type:"range",min:setting.min,max:setting.max,step:setting.step??1,value:value??setting.normal});
    const show=()=>{out.textContent=setting.text?.(+input.value)??input.value;input.setAttribute("aria-valuetext",out.textContent);preview?.(setting.key,input.value)};
    input.oninput=show;input.onchange=()=>change(+input.value);show();
    label.append(input,out);return label;
  }
  function flag(setting,value,change){
    const label=node("label",setting.title,"lookLine"),on=!!(value??setting.normal),toggle=node("button","","switch");
    toggle.type="button";toggle.classList.toggle("on",on);toggle.setAttribute("role","switch");toggle.setAttribute("aria-checked",String(on));
    toggle.onclick=()=>change(on?0:1);label.append(toggle);return label;
  }
  function card(mod){
    const own=state.mods[mod.id],on=!!own?.on,box=node("div","","card entries lookMod");
    const head=node("div","","toolRow"),text=node("div"),toggle=node("button","","switch");
    text.append(node("b",mod.title),node("small",mod.hint));
    const about=node("small","Мод Windhawk, автор "+mod.author+". ");
    about.append(button("Подробнее ↗",()=>window.open("https://windhawk.net/mods/"+mod.id,"_blank","noopener,popup,width=1200,height=850"),"lookLink"));
    text.append(about);
    toggle.setAttribute("role","switch");toggle.setAttribute("aria-checked",String(on));toggle.setAttribute("aria-label",mod.title);
    toggle.classList.toggle("on",on);
    toggle.onclick=()=>on?send("lookOff",{id:mod.id}):send("lookApply",{id:mod.id,values:{}});
    head.append(text,toggle);box.append(head);
    if(mod.picture){const frame=node("div","","lookShot"),img=picture(mod.picture);img.onerror=()=>frame.remove();frame.append(img);box.append(frame)}
    let preview;
    if(mod.preview==="bar"){
      const bar=node("div","","lookBar");bar.setAttribute("aria-hidden","true");
      for(let i=0;i<6;i++){const cell=node("span");cell.append(node("i"));bar.append(cell)}
      preview=(key,value)=>bar.style.setProperty("--"+key,value+"px");
      box.append(bar);
    }
    for(const setting of mod.settings??[]){
      const value=own?.values?.[setting.key],change=next=>send("lookApply",{id:mod.id,values:{[setting.key]:next}});
      box.append(setting.options?pick(mod,setting,mod.pictures&&!on?null:value,change):setting.max===1?flag(setting,value,change):range(setting,value,change,preview));
    }
    return box;
  }
  function sets(){
    const grid=node("div","","lookGrid lookSets");
    for(const set of state.catalog.sets){
      const on=Object.entries(set.themes).every(([id,theme])=>state.mods[id]?.on&&state.mods[id].values?.theme===theme);
      const b=tile(set.title,set.picture,on,()=>send("lookSet",{id:set.id}));
      b.append(node("small",set.hint));grid.append(b);
    }
    return [node("p","Одно нажатие меняет сразу панель задач, «Пуск», уведомления и Проводник. Каждую часть потом можно настроить отдельно.","diskNote"),grid];
  }
  // Pointers are a part of Windows itself: no Windhawk is needed.
  function cursors(){
    const {on,before,size}=state.cursor,box=node("div","","card entries lookMod"),head=node("div","","toolRow"),text=node("div"),grid=node("div","","lookGrid lookCursors");
    text.append(node("b","Набор курсоров"),node("small","Нажмите на набор, и курсор сразу изменится. Pulse запомнит ваш прежний курсор и размер и вернёт их одной кнопкой."));
    head.append(text);
    if(before!=null)head.append(button(before&&before!=="Windows"?"Вернуть «"+before+"»":"Вернуть как было",()=>send("lookCursorBack")));
    for(const pack of state.catalog.cursors){
      const b=tile(pack.title,"cursors/"+pack.id+".png",pack.title===on,()=>send("lookCursor",{id:pack.id}));
      b.append(node("small","Автор "+pack.author));grid.append(b);
    }
    box.append(head,range({title:"Размер курсора",min:1,max:15,normal:1},size,next=>send("lookCursorSize",{size:next})),grid);return box;
  }
  // «Приложения» → «Обновление».
  function winget(type,more,text){
    busy=text;post({type,...more});renderApps();
  }
  const again=()=>{const b=button("Проверить",()=>winget("lookPrograms",{},"Проверяю…"));b.disabled=!!busy;return b};
  function updates(){
    if(!programs)return [];
    if(programs.error)return [again()];
    const box=node("div","","card entries lookMod"),rows=programs.updates,all=node("button","","primary");
    if(!rows.length)return [node("p","Все программы из каталога winget обновлены.","diskNote")];
    const count=()=>{const n=rows.filter(row=>!skipped.has(row.id)).length;all.textContent="Обновить выбранные ("+n+")…";all.disabled=!n||!!busy};
    all.onclick=()=>winget("lookUpgrade",{ids:rows.filter(row=>!skipped.has(row.id)).map(row=>row.id)},"Жду ответа…");
    for(const row of rows){
      const label=node("label","","toolRow"),check=node("input"),text=node("div");
      check.type="checkbox";check.checked=!skipped.has(row.id);check.disabled=!!busy;
      check.onchange=()=>{check.checked?skipped.delete(row.id):skipped.add(row.id);count()};
      text.append(node("b",row.name),node("small",row.version+" → "+row.available));
      label.append(check,text);box.append(label);
    }
    count();
    const line=node("div","","studioLine");line.append(all,again());
    line.lastChild.disabled=!!busy;
    return [node("p","Снимите галочку с того, что трогать не нужно. Перед обновлением сохраните работу и закройте эти программы.","diskNote"),line,box];
  }
  function renderApps(){
    $("#appUpdatesStatus").replaceChildren(busy?loading(busy):programs?.error||programs?.report||"");
    $("#appUpdatesBody").replaceChildren(...updates());
  }
  $('#appTabs [data-tab="appUpdates"]').addEventListener("click",()=>{if(!programs&&!busy)winget("lookPrograms",{},"Ищу обновления…");else renderApps()});
  window.look={node,button,range,tile}; // for wallpaper.js
  function render(){
    const groups=[SETS,WALLS,...new Set(state.catalog.mods.map(mod=>mod.group))];
    tabs.replaceChildren(...groups.map(name=>{
      const b=button(name,()=>{view=name;render();if(name===WALLS)window.wallpaper.open()},name===view?"on":"");
      b.setAttribute("aria-pressed",String(name===view));return b;
    }));
    const count=Object.values(state.mods).filter(own=>own.on).length;
    $("#lookReset").disabled=!count&&state.cursor.before==null&&!state.wallpaper;
    $("#lookStatus").textContent=state.error||(count?"Включено: "+count:"");
    $("#lookSetup").hidden=state.windhawk==="ready"||view===WALLS;
    $("#lookInstall").textContent=state.windhawk==="old"?"Обновить Windhawk…":"Установить Windhawk…";
    host.replaceChildren(...(view===SETS?sets():view===WALLS?[window.wallpaper.box]:[...(view===CURSORS?[cursors()]:[]),...state.catalog.mods.filter(mod=>mod.group===view).map(card)]));
  }
  $("#lookReset").onclick=()=>send("lookReset");
  $("#lookInstall").onclick=()=>send("lookWindhawk");
  const ask=()=>{post({type:"look"});if(view===WALLS)window.wallpaper.open()};
  $('nav [data-page="look"]').addEventListener("click",ask);
  window.chrome?.webview?.addEventListener("message",({data:m})=>{
    if(m.type==="lookProgress"){busy=m.text;renderApps();return}
    if(m.type==="lookPrograms"){busy="";programs=m;renderApps();return}
    if(m.type!=="look")return;
    panel.inert=false;state=m;render();
  });
  // A plain browser: the design can be checked from a server started in the folder of the project.
  if(!window.chrome?.webview)fetch("../rust/src/look.json").then(r=>r.json()).then(catalog=>{
    state={catalog,windhawk:"",cursor:{on:"macOS, чёрный",size:2,before:"Мой курсор"},error:"",mods:{"windows-11-taskbar-styler":{on:true,values:{theme:"DockLike"}},"taskbar-icon-size":{on:true,values:{TaskbarHeight:56,IconSize:32,TaskbarButtonWidth:48}}}};
    programs={updates:[{id:"Git.Git",name:"Git",version:"2.55.0",available:"2.56.1.2"},{id:"Microsoft.VisualStudioCode",name:"Microsoft Visual Studio Code (User)",version:"1.129.1",available:"1.151.1"},{id:"OpenJS.NodeJS.24",name:"Node.js",version:"24.18.0",available:"24.22.3"}]};
    render();renderApps();
  }).catch(()=>{});
})();
