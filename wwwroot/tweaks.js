(()=>{
  const panel=$("#tweaks"), list=$("#tweakList"), query=$("#tweakFilter"), pages=$("#windowsPages");
  const tabs=[...$("#tweakModes").children], status=$("#tweakStatus");
  const category=$("#tweakGroup");
  let rows=[], mode=0;
  function el(tag,text,cls){
    const n=document.createElement(tag);
    if(cls)n.className=cls;
    n.textContent=text;
    return n;
  }
  function request(id,undo){
    panel.inert=true;
    post({type:id?"changeTweak":"tweaks",id,undo});
  }
  let checkOnReturn=false;
  function openPage(id){
    checkOnReturn=true;
    post({type:"windowsPage",id});
  }
  window.addEventListener("focus",()=>{
    if(checkOnReturn && panel.classList.contains("on") && !panel.inert)request();
    checkOnReturn=false;
  });
  function entry(title,hint,button){
    const row=el("div","","toolRow"), text=el("div","");
    text.append(el("b",title),el("small",hint));
    row.append(text,button);
    return row;
  }
  function render(){
    list.replaceChildren();
    pages.hidden=mode!==2;
    category.hidden=query.hidden=mode===2;
    status.hidden=mode===2;
    if(mode===2)return;
    const groups=new Map(), search=query.value.trim().toLowerCase().replaceAll("ё","е");
    for(const r of rows){
      if(mode===1 && r.state!=="undo")continue;
      if(category.value && r.group!==category.value)continue;
      if(![r.title,r.hint,r.group,r.setting].join(" ").toLowerCase().replaceAll("ё","е").includes(search))continue;
      if(!groups.has(r.group)){
        const card=el("div","","card entries");
        groups.set(r.group,card);
        list.append(el("h2",r.group),card);
      }
      const undo=r.state==="undo", editable=undo||r.state==="apply";
      const action=editable?el("button",undo?"Вернуть":"Применить","ghost"):el("span",r.detail);
      if(editable){
        action.setAttribute("aria-label",action.textContent+" · "+r.title);
        action.onclick=()=>request(r.id,undo);
      }
      const system=el("button","В Windows ↗","openSetting");
      system.onclick=()=>openPage(r.id);
      const row=entry(r.title,r.hint,action);
      row.insertBefore(system,action);
      if(r.setting){
        const d=el("details","");
        d.append(el("summary","Параметр реестра"),el("code",r.setting));
        row.firstChild.append(d);
      }
      row.dataset.state=r.state;
      groups.get(r.group).append(row);
    }
    if(!groups.size)list.append(el("p",mode===1&&!search&&!category.value?"Вы ещё не меняли настройки через Pulse.":"Ничего не найдено","diskNote"));
  }
  for(const [id,name,hint] of [
    ["taskview","Виджеты и панель задач","Управление кнопками на панели задач Windows."],
    ["privacy","Диагностика и отзывы","Проверьте, какие данные получает Microsoft."],
    ["notification","Уведомления","Выберите приложения, которым разрешено показывать уведомления."],
    ["delivery","Оптимизация доставки","Настройте обмен обновлениями с другими компьютерами."],
    ["power","Питание и сон","Выберите режим энергопотребления и время отключения экрана."],
    ["security","Безопасность Windows","Проверьте состояние защиты. Отключение повышает риск заражения."],
    ["updates","Центр обновления Windows","Настройте время перезапуска или временную паузу обновлений."],
    ["services","Службы","Открывает консоль администратора. Остановка служб может нарушить работу системы."]
  ]){
    const b=el("button","Открыть ↗","ghost");
    b.onclick=()=>openPage(id);
    pages.append(entry(name,hint,b));
  }
  tabs.forEach((b,i)=>b.onclick=()=>{
    if(i!==mode){query.value="";category.value=""}
    mode=i;tabs.forEach(x=>x.classList.toggle("on",x===b));render();
  });
  query.oninput=category.onchange=render;
  $("#systemTweaks").onclick=()=>$('nav [data-page="tweaks"]').click();
  $("#tweakReload").onclick=()=>request();
  $('nav [data-page="tweaks"]').addEventListener("click",()=>request());
  window.chrome?.webview?.addEventListener("message",({data:m})=>{
    if(m.type!=="tweaks")return;
    panel.inert=false;
    rows=m.rows;
    const selected=category.value;
    category.replaceChildren(new Option("Все разделы · "+rows.length,""));
    for(const group of new Set(rows.map(r=>r.group)))
      category.add(new Option(group+" · "+rows.filter(r=>r.group===group).length,group));
    category.value=selected;
    status.textContent=m.status||"Некоторые изменения вступят в силу после повторного входа в Windows.";
    tabs[1].textContent="Изменено в Pulse · "+rows.filter(r=>r.state==="undo").length;
    render();
  });
})();
