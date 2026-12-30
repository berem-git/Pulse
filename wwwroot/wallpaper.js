// «Персонализация» → «Живые обои». Its box is shown by look.js, whose helpers it uses.
(()=>{
  const {node,button,range}=window.look,KINDS={Film:"Видео",Picture:"Картинка",Page:"Сайт"};
  const box=node("div"),library=node("div","","card entries lookMod"),options=node("div","","card entries lookMod");
  box.id="wall";
  let state,again;
  const set=values=>{post({type:"wallSet",values});refresh()};
  // The process of the wallpapers needs a moment before it can tell how it does.
  function refresh(){clearTimeout(again);again=setTimeout(()=>post({type:"wall"}),2500)}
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
      cell.append(films.tile(item.name,item.picture&&"https://wall.local/"+item.id+".png",s.on&&state.shown.includes(item.id),()=>set({current:item.id,on:true}),KINDS[item.kind]),remove);
      grid.append(cell);
    }
    address.placeholder="Адрес сайта";address.setAttribute("aria-label","Адрес сайта");address.value=library.querySelector(".wallAdd input")?.value??"";
    const site=button("Добавить сайт",null);site.type="submit";
    const file=button("Добавить файл…",()=>post({type:"wallAdd"}),"primary");file.type="button";
    add.onsubmit=event=>{event.preventDefault();if(address.value.trim()){post({type:"wallAddress",address:address.value});address.value="";refresh()}};
    add.append(file,address,site);
    library.replaceChildren(head,s.items.length?grid:node("p","Список пуст. Выберите обои в каталоге ниже или добавьте своё видео.","diskNote"),add);
  }
  function renderOptions(){
    const s=state.settings,items=s.items.map(item=>[item.id,item.name]),rows=[];
    options.hidden=!items.length;
    rows.push(range({title:"Громкость, %",min:0,max:100},s.volume,volume=>set({volume})),
      range({title:"Скорость видео, %",min:25,max:200},s.speed,speed=>set({speed})),
      range({title:"Яркость, %",min:20,max:100},s.brightness,brightness=>set({brightness})),
      choose("Если форма экрана другая",[["cover","Заполнить экран, лишнее обрезать"],["contain","Показать целиком с чёрными полями"],["fill","Растянуть"]],s.fit,fit=>set({fit})),
      choose("Смена обоев",[["off","Не менять"],["round","По кругу, весь список"],["night","Днём одни, ночью другие"]],s.change,change=>set({change})));
    if(s.change==="round"){
      const every=[[5,"5 минут"],[15,"15 минут"],[30,"30 минут"],[60,"час"],[180,"3 часа"],[720,"12 часов"],[1440,"день"]];
      if(!every.some(([minutes])=>minutes===s.minutes))every.push([s.minutes,s.minutes+" мин"]);
      rows.push(choose("Менять каждые",every,s.minutes,minutes=>set({minutes:+minutes})));
    }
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
    if(m.type==="wall"){
      state=m;
      if(m.settings.on)$("#lookReset").disabled=false;
      // A slider or a list in use would lose its place.
      if(!options.contains(document.activeElement)||document.activeElement.tagName==="SELECT")renderOptions();
      renderLibrary();catalog.render();
    }
  });
  // A plain browser: an example.
  if(!window.chrome?.webview){
    state={settings:{on:true,items:[{id:"a",name:"Rainy Forest",source:"D:\\Pulse\\wallpapers\\rainy-forest.mp4",kind:"Film"},{id:"b",name:"Котик",source:"D:\\cat.gif",kind:"Picture"},{id:"c",name:"example.com",source:"https://example.com",kind:"Page"}],
      current:"a",screens:{},change:"night",minutes:60,night:"b",dusk:1260,dawn:420,volume:0,speed:100,brightness:80,fit:"cover"},screens:["1","2"],shown:["a"],status:{error:"",paused:false}};
    renderLibrary();renderOptions();
  }
})();
