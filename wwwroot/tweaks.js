// «Настройки Windows». «Оптимизация», the first tab, is the same rows by their mark: "junk" goes with one press, "ask" only with a tick.
(()=>{
  const panel=$("#tweaks"), list=$("#tweakList"), query=$("#tweakFilter"), pages=$("#windowsPages");
  const tabs=[...$("#tweakModes").children], status=$("#tweakStatus");
  const category=$("#tweakGroup");
  const tune=$("#tune"), ticked=new Set();
  let rows=[], programs=[], mode=0;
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
  const megabytes=b=>Math.round(b/2**20)+" МБ";
  // A program goes with its setting. Without that setting it may start again, so it is ended as junk only when the setting is on.
  function owner(program){
    if(program.mark==="junk"||program.mark==="ask")return program.mark;
    const r=rows.find(r=>r.id===program.mark);
    if(!r||r.state==="locked")return "ask";
    return r.state==="apply"&&r.mark==="ask"?r.id:"junk";
  }
  function renderTune(){
    const open=mark=>rows.filter(r=>r.state==="apply"&&r.mark===mark), running=mark=>programs.filter(p=>owner(p)===mark);
    const junk=open("junk"), waste=running("junk"), games="Игры и фоновые задачи";
    const ask=open("ask").sort((a,b)=>(b.group===games)-(a.group===games)), asked=running("ask");
    for(const id of ticked)if(![...ask,...asked].some(x=>x.id===id))ticked.delete(id);
    const first=el("div","","card entries"), used=waste.reduce((n,p)=>n+p.memory,0);
    first.append(entry(junk.length+waste.length?"Лишнее, которое можно убрать":"Лишнего не найдено",
      junk.length+waste.length?"Реклама, сбор статистики, фоновые задания и настройки для игр. Пользоваться ПК это не мешает.":"Всё лишнее уже отключено.",
      el("span",["настроек: "+junk.length,"программ: "+waste.length,used?megabytes(used):""].filter(Boolean).join(" · "))));
    if(junk.length+waste.length){
      const what=el("details",""), names=el("ul","");
      for(const p of waste)names.append(el("li","Закрыть «"+p.name+"»"));
      for(const r of junk){const item=el("li",r.title);item.title=r.hint;names.append(item)}
      what.append(el("summary","Что именно"),names);first.append(what);
    }
    const bar=el("div","","card applyBar"), text=el("p",""), go=el("button","Оптимизировать","primary"), back=el("button","","ghost");
    const count=()=>{
      go.disabled=!junk.length&&!waste.length&&!ticked.size;
      text.textContent=go.disabled?"Отметьте, что ещё отключить.":"Лишнего: "+(junk.length+waste.length)+" · отмечено вами: "+ticked.size;
    };
    const choice=(x,hint,side)=>{
      const row=el("label","","toolRow"), box=el("input",""), body=el("div","");
      box.type="checkbox";box.checked=ticked.has(x.id);
      box.onchange=()=>{ticked[box.checked?"add":"delete"](x.id);count()};
      body.append(el("b",x.title||x.name),el("small",hint));
      row.append(box,body);
      if(side)row.append(el("span",side));
      return row;
    };
    tune.replaceChildren(first);
    const group=(title,about,items)=>{
      if(!items.length)return;
      const card=el("div","","card entries");
      card.append(...items);
      tune.append(el("h2",title),el("p",about,"diskNote"),card);
    };
    group("Решите сами","Здесь вы что-то теряете. Без галочки Pulse это не трогает.",ask.map(r=>{
      const memory=running(r.id).reduce((n,p)=>n+p.memory,0);
      return choice(r,r.hint,memory?megabytes(memory):"");
    }));
    group("Программы в фоне","Работают без окна. Pulse закроет только отмеченные, в следующий раз они запустятся как обычно.",asked.map(p=>choice(p,p.hint,megabytes(p.memory))));
    const undo=rows.filter(r=>r.state==="undo"&&r.mark).map(r=>r.id);
    back.textContent="Вернуть как было · "+undo.length;back.hidden=!undo.length;
    const send=m=>{panel.inert=true;post({type:"tune",...m})};
    back.onclick=()=>send({settings:undo,programs:[],undo:true});
    go.onclick=()=>send({
      settings:[...junk,...ask.filter(r=>ticked.has(r.id))].map(r=>r.id),
      programs:programs.filter(p=>{const o=owner(p);return o==="junk"||ticked.has(o==="ask"?p.id:o)}).map(p=>p.id)
    });
    bar.append(text,back,go);tune.append(bar);count();
  }
  function render(){
    list.replaceChildren();
    tune.hidden=mode!==0;
    pages.hidden=mode!==3;
    category.hidden=query.hidden=mode===0||mode===3;
    status.hidden=mode===3;
    if(mode===0)renderTune();
    if(mode===0||mode===3)return;
    const groups=new Map(), search=query.value.trim().toLowerCase().replaceAll("ё","е");
    for(const r of rows){
      if(mode===2 && r.state!=="undo")continue;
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
        d.append(el("summary","Что меняется"),el("code",r.setting));
        row.firstChild.append(d);
      }
      row.dataset.state=r.state;
      groups.get(r.group).append(row);
    }
    if(!groups.size)list.append(el("p",mode===2&&!search&&!category.value?"Вы ещё не меняли настройки через Pulse.":"Ничего не найдено","diskNote"));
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
  $("#tweakReload").onclick=()=>request();
  $('nav [data-page="tweaks"]').addEventListener("click",()=>request());
  function show(m){
    panel.inert=false;
    rows=m.rows;programs=m.programs;
    const selected=category.value;
    category.replaceChildren(new Option("Все разделы · "+rows.length,""));
    for(const group of new Set(rows.map(r=>r.group)))
      category.add(new Option(group+" · "+rows.filter(r=>r.group===group).length,group));
    category.value=selected;
    status.textContent=m.status||"Некоторые изменения вступят в силу после повторного входа в Windows.";
    tabs[2].textContent="Изменено в Pulse · "+rows.filter(r=>r.state==="undo").length;
    render();
    if(m.status)status.scrollIntoView({block:"center"}); // the button is at the bottom of a long page
  }
  window.chrome?.webview?.addEventListener("message",({data:m})=>{if(m.type==="tweaks")show(m)});
  // A plain browser: an example.
  if(!window.chrome?.webview){
    const games="Игры и фоновые задачи", background="Фоновые службы и задания";
    const row=(id,mark,state,group,title,hint)=>({id,mark,state,group,title,hint,detail:"По умолчанию",setting:"HKCU\\Software\\Example  ·  1 → 0"});
    show({rows:[
      row("windowed","junk","apply",games,"Ускорить игры в окне","Меньше задержка в играх, запущенных в окне."),
      row("delivery","junk","apply","Скорость и память","Не раздавать обновления другим ПК","Обновления приходят как раньше."),
      row("taskCeip","junk","apply",background,"Не собирать статистику использования","Программа улучшения качества."),
      row("game","junk","undo",games,"Включить игровой режим","Больше ресурсов игре."),
      row("printing","ask","apply",background,"Отключить печать","Принтеры перестанут работать, «Печать в PDF» тоже. Подходит, если вы ничего не печатаете."),
      row("phoneApp","ask","apply","Скорость и память","Удалить «Связь с телефоном»","Звонки, сообщения и фото телефона на этом ПК и телефон в Проводнике перестанут работать. Просто закрыть программу мало: Windows запускает её снова при входе, после сна и по расписанию."),
      row("powerMode","ask","apply",games,"Режим питания «Максимальная производительность»","Процессор реже сбрасывает частоту, игры идут ровнее. Больше нагрев, шум и расход энергии."),
      row("extensions","","apply","Проводник","Показывать расширения файлов","Видно полное имя файла.")
    ],programs:[
      {id:"a",name:"Microsoft Edge Update",hint:"Проверяет обновления Edge, запустится сама по расписанию",mark:"junk",memory:9e6},
      {id:"b",name:"PhoneExperienceHost",hint:"Связь с телефоном",mark:"phoneApp",memory:7e7},
      {id:"c",name:"Steam",hint:"Прервутся загрузки. Если игра из Steam запущена, она может закрыться.",mark:"ask",memory:2.4e8}
    ]});
  }
})();
