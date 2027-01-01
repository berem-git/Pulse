// «Персонализация» → «Живые обои». Its box is shown by look.js, whose helpers it uses.
(()=>{
  const {node,button,range}=window.look,KINDS={Film:"Видео",Picture:"Картинка",Page:"Сайт"};
  const box=node("div"),library=node("div","","card entries lookMod"),looks=node("div","","card entries lookMod"),options=node("div","","card entries lookMod");
  box.id="wall";
  let state,again,turn,picked; // `picked`: the item whose settings are shown
  const set=values=>{post({type:"wallSet",values});refresh()};
  // The process of the wallpapers needs a moment before it can tell how it does.
  function refresh(){clearTimeout(again);again=setTimeout(()=>post({type:"wall"}),2500)}
  const period=seconds=>[seconds>=60&&Math.floor(seconds/60)+" мин",seconds%60&&seconds%60+" сек"].filter(Boolean).join(" ");
  function line(title,control){const label=node("label",title,"lookLine");label.append(control);return label}
  function choose(title,rows,value,change){
    const select=node("select","","inp");
    for(const [id,text] of rows)select.add(new Option(text,id));
    select.value=value;select.onchange=()=>change(select.value);
    return line(title,select);
  }
  function time(title,minutes,change){
    const input=node("input","","inp");input.type="time";
    input.value=String(Math.floor(minutes/60)).padStart(2,"0")+":"+String(minutes%60).padStart(2,"0");
    input.onchange=()=>{const [h,m]=input.value.split(":").map(Number);if(Number.isInteger(h+m))change(h*60+m)};
    return line(title,input);
  }
  // The order of the tiles on the page is the order of the list, as with the lines of overlay.js.
  function gripOf(item,cell,grid){
    const grip=button("⠿",null,"grip"),save=()=>post({type:"wallOrder",ids:[...grid.children].map(cell=>cell.dataset.id)});
    grip.title="Перетащите обои или нажмите стрелку";grip.setAttribute("aria-label","Передвинуть «"+item.name+"»");
    const pass=(other,back)=>back?other.before(cell):other.after(cell);
    grip.onkeydown=e=>{
      const back=["ArrowLeft","ArrowUp"].includes(e.key),other=back?cell.previousElementSibling:["ArrowRight","ArrowDown"].includes(e.key)?cell.nextElementSibling:null;
      if(!other)return;
      e.preventDefault();pass(other,back);grip.focus();save();
    };
    grip.onpointerdown=e=>{
      if(e.button)return;
      e.preventDefault();cell.classList.add("moved");
      const move=e=>{
        const cells=[...grid.children],other=cells.find(other=>{const box=other.getBoundingClientRect();return e.clientX>=box.left&&e.clientX<box.right&&e.clientY>=box.top&&e.clientY<box.bottom});
        if(other&&other!==cell)pass(other,cells.indexOf(other)<cells.indexOf(cell));
      };
      const end=()=>{
        document.removeEventListener("pointermove",move);
        for(const type of ["pointerup","pointercancel"])document.removeEventListener(type,end);
        cell.classList.remove("moved");save();
      };
      document.addEventListener("pointermove",move);
      for(const type of ["pointerup","pointercancel"])document.addEventListener(type,end);
    };
    return grip;
  }
  function pick(id){picked=id;renderLook();mark()}
  // What is on the desktop now. By the clock only this changes: the tiles stay, one may be held.
  function mark(){
    const s=state.settings;
    for(const cell of library.querySelectorAll(".wallItem")){
      const tile=cell.querySelector(".lookTile"),on=s.on&&state.shown.includes(cell.dataset.id);
      tile.classList.toggle("on",on);tile.setAttribute("aria-pressed",String(on));
      const gear=cell.querySelector(".wallGear"),open=cell.dataset.id===picked;
      gear?.classList.toggle("on",open);gear?.setAttribute("aria-pressed",String(open));
    }
    clearTimeout(turn);
    if(s.on&&state.left!=null)turn=setTimeout(()=>box.offsetParent&&post({type:"wall"}),state.left+700); // the process looks at the clock twice a second
  }
  function renderLibrary(){
    const s=state.settings,head=node("div","","toolRow"),text=node("div"),toggle=node("button","","switch"),grid=node("div","","lookGrid"),file=button("Добавить свои…",()=>post({type:"wallAdd"}));
    const status=state.status.error||(!s.on?"Видео или анимированная картинка вместо неподвижного фона. Обычные обои Windows остаются на месте и видны, когда живые выключены.":
      state.status.paused?"Сейчас на паузе: стол закрыт окном.":"Замирают, когда стол закрыт игрой или развёрнутым окном, при блокировке и экономии заряда.");
    text.append(node("b","Живые обои"),node("small",status,state.status.error?"wallError":""));
    toggle.type="button";toggle.classList.toggle("on",s.on);toggle.disabled=!s.items.length;
    toggle.setAttribute("role","switch");toggle.setAttribute("aria-checked",String(s.on));toggle.setAttribute("aria-label","Живые обои");
    toggle.onclick=()=>set({on:!s.on});
    file.type="button";head.append(text,file,toggle);
    for(const item of s.items){
      const cell=node("div","","wallItem"),remove=button("×",()=>{post({type:"wallRemove",id:item.id});refresh()},"wallRemove");
      remove.title="Убрать из списка"+(item.own?", видео — в корзину":item.kind==="Page"?"":", файл останется");remove.setAttribute("aria-label","Убрать «"+item.name+"»");
      cell.dataset.id=item.id;
      cell.append(films.tile(item.name,item.picture&&"https://wall.local/"+item.id+".png",false,()=>{pick(item.id);set({current:item.id,on:true})},KINDS[item.kind]),remove);
      if(s.items.length>1){
        const gear=button("⚙\uFE0E",()=>{pick(item.id);looks.scrollIntoView({block:"nearest"})},"wallGear");
        gear.title="Настройки этих обоев";gear.setAttribute("aria-label","Настройки «"+item.name+"»");
        cell.append(gear,gripOf(item,cell,grid));
      }
      grid.append(cell);
    }
    const held=document.activeElement.matches(".wallItem .grip")&&document.activeElement.parentNode.dataset.id;
    library.replaceChildren(head,s.items.length?grid:node("p","Список пуст. Выберите обои в каталоге ниже или добавьте свои.","diskNote"));
    if(held)[...grid.children].find(cell=>cell.dataset.id===held)?.querySelector(".grip")?.focus();
    mark();
  }
  // What the picked item has of its own.
  function renderLook(){
    const s=state.settings,item=s.items.find(item=>item.id===picked);
    looks.hidden=!item;looks.dataset.id=picked;
    if(!item)return;
    const look=item.look,tune=key=>value=>{look[key]=value;post({type:"wallLook",id:item.id,values:{[key]:value}});refresh()},rows={};
    if(item.kind!=="Picture")rows.volume=range({title:"Громкость, %",min:0,max:100},look.volume,tune("volume"));
    if(item.kind==="Film")rows.speed=range({title:"Скорость видео, %",min:25,max:200},look.speed,tune("speed"));
    rows.brightness=range({title:"Яркость, %",min:20,max:100},look.brightness,tune("brightness"));
    if(item.kind!=="Page")rows.fit=choose("Если форма экрана другая",[["cover","Заполнить экран, лишнее обрезать"],["contain","Показать целиком с чёрными полями"],["fill","Растянуть"]],look.fit,tune("fit"));
    // More than ten minutes only where it was chosen in 2.16.0 or before.
    if(s.change==="round")rows.seconds=range({title:"Сколько показывать",min:10,max:Math.max(600,look.seconds),step:10,text:period},look.seconds,tune("seconds"));
    const head=node("div","","toolRow"),text=node("div"),many=s.items.length>1;
    text.append(node("b","Настройки «"+item.name+"»"),node("small",many?"Только для этих обоев. Чтобы настроить другие, нажмите ⚙\uFE0E на их плитке.":"У каждых обоев они свои."));head.append(text);
    // Only what is in view: a picture has no volume to give.
    if(many)head.append(button("Так же для всех",()=>{set(Object.fromEntries(Object.keys(rows).map(key=>[key,look[key]])));toast("Эти настройки теперь у всех обоев")}));
    looks.replaceChildren(head,...Object.values(rows));
  }
  function renderOptions(){
    const s=state.settings,items=s.items.map(item=>[item.id,item.name]),rows=[];
    options.hidden=!items.length;
    rows.push(choose("Смена обоев",[["off","Не менять"],["round","По времени, весь список по кругу"],["night","Днём одни, ночью другие"]],s.change,change=>set({change})));
    if(s.change==="night")rows.push(choose("Днём",items,s.current,current=>set({current})),choose("Ночью",items,s.night,night=>set({night})),
      time("Ночь начинается",s.dusk,dusk=>set({dusk})),time("Ночь кончается",s.dawn,dawn=>set({dawn})));
    if(state.screens.length>1)state.screens.forEach((screen,i)=>rows.push(choose("Монитор "+(i+1),[["","Как у всех"],...items],s.screens[screen]??"",id=>{
      const screens={...s.screens};if(id)screens[screen]=id;else delete screens[screen];
      set({screens});
    })));
    options.replaceChildren(...rows);
  }
  function own(film){return state?.settings.items.find(item=>item.source.endsWith("\\"+film.page.replaceAll("/","")+".mp4"))}
  const catalog=films.catalog({
    note:"Бесплатные видео в 4K с сайта ",
    rights:". Права на видео принадлежат авторам, скачанное хранится в папке Pulse.",
    look(film){const item=own(film);return {on:!!item&&state.settings.on&&state.shown.includes(item.id),act:item?"Включить":"Установить",text:item?"Уже в списке":"Посмотреть"}},
    hint:"Для просмотра качество снижено, установится 4K.",
    press(film){const item=own(film);if(!item)return films.load(film,false);pick(item.id);set({current:item.id,on:true})}
  });
  box.append(library,looks,options,catalog.box);
  window.wallpaper={box,open(){post({type:"wall"});catalog.open()}};
  window.chrome?.webview?.addEventListener("message",({data:m})=>{
    if(m.type==="wall"&&!library.querySelector(".moved")){ // a tile that is let go asks again
      const facts=m=>JSON.stringify({...m,shown:0,left:0}),same=state&&facts(state)===facts(m),items=m.settings.items;
      const added=state&&items.find(item=>!state.settings.items.some(old=>old.id===item.id));
      state=m;
      if(added||!items.some(item=>item.id===picked))picked=added?.id??m.shown[0]??items[0]?.id;
      // A slider or a list in use would lose its place.
      const used=box=>box.contains(document.activeElement)&&document.activeElement.tagName!=="SELECT";
      if(m.settings.on)$("#lookReset").disabled=false;
      if(same)mark();
      else{
        if(!used(options))renderOptions();
        if(looks.dataset.id!==picked||!used(looks))renderLook();
        renderLibrary();
      }
      catalog.render();
    }
  });
  // A plain browser: an example.
  if(!window.chrome?.webview){
    const look=(speed,seconds)=>({volume:0,speed,brightness:80,fit:"cover",seconds});
    state={settings:{on:true,items:[{id:"a",name:"Rainy Forest",source:"D:\\Pulse\\wallpapers\\rainy-forest.mp4",kind:"Film",look:look(140,90)},{id:"b",name:"Котик",source:"D:\\cat.gif",kind:"Picture",look:look(100,10)},{id:"c",name:"example.com",source:"https://example.com",kind:"Page",look:look(100,60)}],
      current:"a",screens:{},change:"round",since:Date.now(),night:"b",dusk:1260,dawn:420},screens:["1","2"],shown:["a"],left:90000,status:{error:"",paused:false}};
    picked="a";renderLibrary();renderLook();renderOptions();
  }
})();
