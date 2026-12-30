(() => {
  const host=$("#updateParts");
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
    $("#updateCheck").disabled=state.checking;wait($("#updateCheck"),!!state.checking);
    if(state.parts.length)host.replaceChildren(...state.parts.map((part,p)=>shown(part,view)&&card(part,p)).filter(Boolean)); // the numbers are those of the whole list
    else host.replaceChildren(state.checking?loading("Проверяю сайты производителей…"):"Проверка не удалась. Нажмите «Проверить».");
  }
  const ask=again=>post({type:"updates",again});
  $('nav [data-page="updates"]').addEventListener("click",()=>ask(false));
  $("#updateCheck").onclick=()=>ask(true);
  $("#updateTabs").onclick=e=>{if(e.target.dataset.view){view=e.target.dataset.view;render()}};
  $("#updatePick").onclick=()=>post({type:"updateFolder"});
  $("#updateOpen").onclick=()=>post({type:"updateOpen"});
  let page="",asked=false;
  const offer=$("#releaseCard");
  $("#releaseCheck").onclick=()=>{asked=true;post({type:"updateSelfCheck"})};
  $("#releaseInstall").onclick=offer.querySelector(".primary").onclick=()=>post({type:"updateSelf"});
  $("#releasePage").onclick=offer.querySelector(".link").onclick=()=>window.open(page,"_blank","noopener,popup,width=1200,height=850");
  // The notes of a release: a block for every heading in bold, with its paragraphs and lists. Text only, whatever GitHub sends.
  function news(text){
    const blocks=[];
    const rich=(tag,line)=>{
      const n=node(tag);
      line.replace(/\[([^\]]*)\]\([^)]*\)/g,"$1").replaceAll("`","").split("**").forEach((part,i)=>n.append(i%2?node("b",part):part));
      return n;
    };
    for(const line of text.split("\n").map(line=>line.trim()).filter(Boolean)){
      const title=line.match(/^\*\*([^*]+)\*\*$/);
      if(title||!blocks.length)blocks.push(node("div"));
      const block=blocks.at(-1);
      if(title)block.append(node("h3",title[1]));
      else if(!line.startsWith("- "))block.append(rich("p",line));
      else{
        if(block.lastChild?.tagName!=="UL")block.append(node("ul"));
        block.lastChild.append(rich("li",line.slice(2)));
      }
    }
    return blocks;
  }
  function showRelease(m){
    page=m.page;$("#version").textContent="Версия "+m.version;
    $("#versionNote").textContent=m.newer?"Вышла версия "+m.newer+".":m.checked?"У вас последняя версия.":"Новая версия скачивается с GitHub. Настройки сохраняются.";
    $("#release").hidden=offer.hidden=!m.newer;
    if(m.newer){
      $("#release span").textContent="Вышла версия "+m.newer;
      $("#releaseTitle").textContent="Pulse "+m.newer;
      const day=new Date(m.date);
      offer.querySelector("small").textContent=["Вышло обновление",isNaN(day)?"":day.toLocaleDateString("ru-RU",{day:"numeric",month:"long"}),m.size?(m.size/1048576).toFixed(1).replace(".",",")+" МБ":"","у вас "+m.version].filter(Boolean).join(" · ");
      const list=offer.querySelector(".releaseNews");
      list.replaceChildren(...news(m.news||""));list.hidden=!list.firstChild;
      if(asked)offer.scrollIntoView({block:"nearest",behavior:matchMedia("(prefers-reduced-motion:reduce)").matches?"auto":"smooth"});
    }
    asked=false;
  }
  $("#pawnioInstall").onclick=()=>post({type:"updatePawnio"});
  // The files may have been moved or installed meanwhile.
  document.addEventListener("visibilitychange",()=>{if(!document.hidden&&$("#updates.on"))ask(false)});
  window.chrome?.webview?.addEventListener("message",({data:m})=>{
    if(m.type==="updates"){state=m;render()}
    if(m.type==="release")showRelease(m);
    if(m.type==="work")offer.querySelector(".primary").disabled=m.rows.length>0;
  });
})();
