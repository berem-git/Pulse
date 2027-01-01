// «Персонализация» → «Живые обои». Its box is shown by look.js, whose helpers it uses.
(()=>{
  const {node,button,range}=window.look,KINDS={Film:"Видео",Picture:"Картинка",Page:"Сайт"};
  const box=node("div"),library=node("div","","card entries lookMod"),options=node("div","","card entries lookMod");
  box.id="wall";
  let state,again,turn;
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
  // What is on the desktop now. By the clock only this changes: the tiles stay, one may be held and an address half typed.
  function mark(){
    const s=state.settings,every=s.seconds*1000;
    for(const cell of library.querySelectorAll(".wallItem")){
      const tile=cell.querySelector(".lookTile"),on=s.on&&state.shown.includes(cell.dataset.id);
      tile.classList.toggle("on",on);tile.setAttribute("aria-pressed",String(on));
    }
    clearTimeout(turn);
    if(s.on&&s.change==="round")turn=setTimeout(()=>box.offsetParent&&post({type:"wall"}),every-(Date.now()-s.since)%every+700); // the process looks at the clock twice a second
  }
  function renderLibrary(){
    const s=state.settings,head=node("div","","toolRow"),text=node("div"),toggle=node("button","","switch"),grid=node("div","","lookGrid"),add=node("form","","studioLine wallAdd"),address=node("input","","inp");
    const status=state.status.error||(!s.on?"Видео, картинка или сайт вместо неподвижного фона. Обычные обои Windows остаются на месте и видны, когда живые выключены.":
      state.status.paused?"Сейчас на паузе: стол закрыт окном.":"Замирают, когда стол закрыт игрой или развёрнутым окном, при блокировке и экономии заряда.");
    text.append(node("b","Живые обои"),node("small",status,state.status.error?"wallError":""));
    toggle.type="button";toggle.classList.toggle("on",s.on);toggle.disabled=!s.items.length;
    toggle.setAttribute("role","switch");toggle.setAttribute("aria-checked",String(s.on));toggle.setAttribute("aria-label","Живые обои");
    toggle.onclick=()=>set({on:!s.on});
    head.append(text,toggle);
    for(const item of s.items){
      const cell=node("div","","wallItem"),remove=button("×",()=>{post({type:"wallRemove",id:item.id});refresh()},"wallRemove");
      remove.title="Убрать из списка"+(item.own?", видео — в корзину":item.kind==="Page"?"":", файл останется");remove.setAttribute("aria-label","Убрать «"+item.name+"»");
      cell.dataset.id=item.id;
      cell.append(films.tile(item.name,item.picture&&"https://wall.local/"+item.id+".png",false,()=>set({current:item.id,on:true}),KINDS[item.kind]),remove);
      if(s.items.length>1)cell.append(gripOf(item,cell,grid));
      grid.append(cell);
    }
    const held=document.activeElement.matches(".wallItem .grip")&&document.activeElement.parentNode.dataset.id;
    address.placeholder="Адрес сайта";address.setAttribute("aria-label","Адрес сайта");address.value=library.querySelector(".wallAdd input")?.value??"";
    const site=button("Добавить сайт",null);site.type="submit";
    const file=button("Добавить файл…",()=>post({type:"wallAdd"}),"primary");file.type="button";
    add.onsubmit=event=>{event.preventDefault();if(address.value.trim()){post({type:"wallAddress",address:address.value});address.value="";refresh()}};
    add.append(file,address,site);
    library.replaceChildren(head,s.items.length?grid:node("p","Список пуст. Выберите обои в каталоге ниже или добавьте своё видео.","diskNote"),add);
    if(held)[...grid.children].find(cell=>cell.dataset.id===held)?.querySelector(".grip")?.focus();
    mark();
  }
  function renderOptions(){
    const s=state.settings,items=s.items.map(item=>[item.id,item.name]),rows=[];
    options.hidden=!items.length;
    rows.push(range({title:"Громкость, %",min:0,max:100},s.volume,volume=>set({volume})),
      range({title:"Скорость видео, %",min:25,max:200},s.speed,speed=>set({speed})),
      range({title:"Яркость, %",min:20,max:100},s.brightness,brightness=>set({brightness})),
      choose("Если форма экрана другая",[["cover","Заполнить экран, лишнее обрезать"],["contain","Показать целиком с чёрными полями"],["fill","Растянуть"]],s.fit,fit=>set({fit})),
      choose("Смена обоев",[["off","Не менять"],["round","По времени, весь список по кругу"],["night","Днём одни, ночью другие"]],s.change,change=>set({change})));
    // More than ten minutes only where it was chosen in 2.16.0 or before.
    if(s.change==="round")rows.push(range({title:"Менять каждые",min:10,max:Math.max(600,s.seconds),step:10,text:period},s.seconds,seconds=>set({seconds})));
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
    press(film){const item=own(film);item?set({current:item.id,on:true}):films.load(film,false)}
  });
  box.append(library,options,catalog.box);
  window.wallpaper={box,open(){post({type:"wall"});catalog.open()}};
  window.chrome?.webview?.addEventListener("message",({data:m})=>{
    if(m.type==="wall"&&!library.querySelector(".moved")){ // a tile that is let go asks again
      const facts=m=>JSON.stringify({...m,shown:0}),same=state&&facts(state)===facts(m);
      state=m;
      if(m.settings.on)$("#lookReset").disabled=false;
      if(same)mark();
      // A slider or a list in use would lose its place.
      else if(!options.contains(document.activeElement)||document.activeElement.tagName==="SELECT")renderOptions();
      if(!same)renderLibrary();
      catalog.render();
    }
  });
  // A plain browser: an example.
  if(!window.chrome?.webview){
    state={settings:{on:true,items:[{id:"a",name:"Rainy Forest",source:"D:\\Pulse\\wallpapers\\rainy-forest.mp4",kind:"Film"},{id:"b",name:"Котик",source:"D:\\cat.gif",kind:"Picture"},{id:"c",name:"example.com",source:"https://example.com",kind:"Page"}],
      current:"a",screens:{},change:"round",seconds:90,since:Date.now(),night:"b",dusk:1260,dawn:420,volume:0,speed:100,brightness:80,fit:"cover"},screens:["1","2"],shown:["a"],status:{error:"",paused:false}};
    renderLibrary();renderOptions();
  }
})();
