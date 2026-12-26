(() => {
  const host=$("#updateParts"),bar=$("#updateBar");
  let view="bios"; // the tab
  let all=new Set(), state; // names of the parts whose whole list is open
  const SHORT=5;
  function node(tag,text,cls){
    const n=document.createElement(tag);n.textContent=text||"";if(cls)n.className=cls;return n;
  }
  function button(label,action,title){
    const b=node("button",label,"ghost");b.onclick=action;if(title)b.title=title;return b;
  }
  // 621.47 against 621.40, 26.12.1 against 26.2.2
  function newer(a,b){
    const [x,y]=[a,b].map(v=>v.split(".").map(Number));
    for(let i=0;i<Math.max(x.length,y.length);i++){const d=(x[i]||0)-(y[i]||0);if(d)return d>0}
    return false;
  }
  function row(part,p,release,index){
    const tr=node("tr"),name=node("td",release.version),actions=node("td");
    const own=release.version===part.version;
    for(const text of [own&&"установлена",release.note].filter(Boolean))name.append(node("small",text));
    const send=(type,more)=>()=>post({type,part:p,index,...more});
    if(release.have){
      if(part.bios)actions.append(node("small","скачан"));
      else actions.append(
        button("Установить",send("updateInstall",{clean:false}),"Запустить установщик поверх текущего драйвера"),
        button("Чисто через DDU…",send("updateInstall",{clean:true}),"Полностью удалить старый драйвер через Display Driver Uninstaller, затем поставить этот"));
    }else{
      const load=button("Скачать",send("updateLoad"));load.disabled=!!state.loading;actions.append(load);
    }
    tr.append(name,node("td",release.date),node("td",release.size),actions);
    return tr;
  }
  const latestOf=part=>part.releases.find(r=>r.note!=="бета");
  const outdated=part=>{const latest=latestOf(part);return !!latest&&!!part.version&&newer(latest.version,part.version)};
  function card(part,p){
    const box=node("div","","card");
    box.append(node("h3",(part.bios?"BIOS · ":"Видеокарта · ")+(part.name||"модель неизвестна")));
    if(part.version){
      const line=node("div","","studioLine");
      line.append(node("p","Установлено: "+part.version+(part.date?" от "+part.date:"")));
      if(!part.bios)line.append(button("Удалить текущий драйвер через DDU…",()=>post({type:"updateRemove",part:p}),"Открыть Display Driver Uninstaller и полностью удалить драйвер видеокарты"));
      box.append(line);
    }
    const latest=latestOf(part);
    if(latest&&part.version){
      const update=outdated(part);
      box.append(node("p",update?"Есть новая версия: "+latest.version+" от "+latest.date:"Новее установленной версии нет.",update?"new":""));
    }
    if(part.note)box.append(node("p",part.note));
    if(part.releases.length){
      const table=node("table"),head=node("tr"),body=node("tbody"),thead=node("thead");
      for(const title of ["Версия","Дата","Размер",""])head.append(node("th",title));
      const open=all.has(part.name),shown=open?part.releases:part.releases.slice(0,SHORT);
      thead.append(head);shown.forEach((release,i)=>body.append(row(part,p,release,i)));
      table.append(thead,body);box.append(table);
    }
    const line=node("div","","studioLine");
    if(part.releases.length>SHORT)line.append(button(all.has(part.name)?"Свернуть":"Показать все версии ("+part.releases.length+")",()=>{
      all.has(part.name)?all.delete(part.name):all.add(part.name);render();
    }));
    if(part.page)line.append(button("Открыть сайт производителя",()=>window.open(part.page,"_blank","noopener,popup,width=1200,height=850")));
    if(line.childElementCount)box.append(line);
    return box;
  }
  function render(){
    if(!state)return;
    const shown=(part,tab)=>part.bios===(tab==="bios");
    for(const b of $("#updateTabs").children){
      b.classList.toggle("on",b.dataset.view===view);b.setAttribute("aria-pressed",String(b.dataset.view===view));
      const fresh=state.parts.some(part=>shown(part,b.dataset.view)&&outdated(part));
      b.classList.toggle("fresh",fresh);b.title=fresh?"Есть новая версия":"";
    }
    $("#updateFolder").textContent=state.folder||"не выбрана, файлы с сайтов попадут в «Загрузки» Windows";
    $("#updatePick").textContent=state.folder?"Изменить…":"Выбрать папку…";
    $("#updateOpen").hidden=!state.folder;
    $("#updateCheck").disabled=state.checking;
    $("#updateLoad").hidden=!state.loading;
    if(state.loading&&$("#updateFile").dataset.name!==state.loading){
      $("#updateFile").dataset.name=$("#updateFile").textContent=state.loading;bar.removeAttribute("value");
    }
    if(!state.loading)delete $("#updateFile").dataset.name;
    if(state.parts.length)host.replaceChildren(...state.parts.map((part,p)=>shown(part,view)&&card(part,p)).filter(Boolean)); // the numbers are those of the whole list
    else host.textContent=state.checking?"Проверяю сайты производителей…":"Проверка не удалась. Нажмите «Проверить снова».";
  }
  const ask=again=>post({type:"updates",again});
  $('nav [data-page="updates"]').addEventListener("click",()=>ask(false));
  $("#updateCheck").onclick=()=>ask(true);
  $("#updateTabs").onclick=e=>{if(e.target.dataset.view){view=e.target.dataset.view;render()}};
  $("#updatePick").onclick=()=>post({type:"updateFolder"});
  $("#updateOpen").onclick=()=>post({type:"updateOpen"});
  $("#updateStop").onclick=()=>post({type:"updateStop"});
  $("#pawnioInstall").onclick=()=>post({type:"updatePawnio"});
  // The files may have been moved or installed meanwhile.
  document.addEventListener("visibilitychange",()=>{if(!document.hidden&&$("#updates.on"))ask(false)});
  window.chrome?.webview?.addEventListener("message",({data:m})=>{
    if(m.type==="updates"){state=m;render()}
    if(m.type==="updateProgress"&&state?.loading){
      const mb=n=>Math.round(n/1048576).toLocaleString("ru-RU");
      if(m.total){bar.max=m.total;bar.value=m.done}
      $("#updateFile").textContent=state.loading+" · "+mb(m.done)+(m.total?" из "+mb(m.total):"")+" МБ";
    }
  });
})();
