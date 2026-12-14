(() => {
  const widgets = {
    clock: ["Часы и дата",144,63,14,9],
    weather: ["Погода",124,46,179,17],
    music: ["Музыка и обложка",290,60,15,166]
  };
  function widget(kind) {
    const [,,,x,y] = widgets[kind];
    return {kind,x,y,scale:1,color:"#ffffff"};
  }
  const defaults = () => ({background:"1",widgets:["clock","weather","music"].map(widget)});
  const initial = () => ({home:defaults(),city:"Бишкек"});
  let saved={};
  let draft = initial(), tab = "library", selected, dirty = false, delay, lastPreview;
  const layout = () => draft.home;
  const lookup = kind => layout().widgets.find(w => w.kind === kind);
  const editing = () => $("#lcd.on") && tab === "designer";
  const conditions=["Ясно","Пасмурно","Дождь","Гроза","Снег","Туман"];
  const times=["Утро","День","Вечер","Ночь"];
  function weatherTile(tile,index){
    if(!S.weatherSheet || tile.dataset.index===String(index))return;
    const {x,y}=S.weatherSheet, col=index%4,row=Math.floor(index/4);
    const w=x[col+1]-x[col]-6,h=y[row+1]-y[row]-6;
    tile.style.backgroundSize=(100*x[4]/w)+"% "+(100*y[6]/h)+"%";
    tile.style.backgroundPosition=(100*(x[col]+3)/(x[4]-w))+"% "+(100*(y[row]+3)/(y[6]-h))+"%";
    tile.dataset.index=index;
    tile.title=conditions[row]+" · "+times[col];
  }
  const builtIn = bg => ["0","1","2"].includes(bg);
  function weatherPanel(){
    const library=tab==="library", current=library?S.lcd?.design:draft;
    const home=current?.home;
    const on=!!(home?.atmosphere && builtIn(home.background) && (!library||current.enabled));
    const toggle=$("#atmosphere");
    toggle.classList.toggle("on",on);
    toggle.setAttribute("aria-checked",String(on));
    const active=S.lcd?.design;
    const applied=!!(active?.enabled && active.home.atmosphere && builtIn(active.home.background));
    $("#weatherLighting").hidden=!on || typeof S.weatherRgb!=="boolean";
    const rgb=$("#weatherRgb");
    rgb.disabled=!applied;
    rgb.classList.toggle("on",applied && S.weatherRgb);
    rgb.setAttribute("aria-checked",String(applied && S.weatherRgb));
    $("#weatherRgbHint").textContent=!applied ? "Сначала примените фон на экране" :
      S.weatherRgb ? "При смене фона на обычный вернётся прежняя подсветка" :
      "Цвет подсветки ПК будет меняться вместе с погодой и временем суток";
    const city=current?.city||"Бишкек";
    $("#weatherHint").textContent=library ?
      (on ? city+" · Включено · Погода и время суток меняют пейзаж" : "Включить пейзаж в конструкторе · "+city) :
      (dirty ? "Для сохранения нажмите «Применить на экране»" : city+" · "+(on?"Погода и время суток":"Без погодных эффектов"));
    const strip=$("#weatherStrip");
    weatherTile($("#weatherThumb"), S.weatherIndex>=0 ? S.weatherIndex : 0);
    if(!strip.childElementCount && S.weatherSheet){
      for(let i=0;i<24;i++){
        const figure=document.createElement("figure"), tile=document.createElement("span");
        weatherTile(tile,i);
        figure.append(tile,tile.title);
        strip.append(figure);
      }
    }
  }
  $("#weatherRgb").onclick=()=>post({type:"weatherRgb",enabled:!S.weatherRgb});
  $("#weatherExamples").onclick=e=>{
    const strip=$("#weatherStrip");
    strip.hidden=!strip.hidden;
    e.currentTarget.setAttribute("aria-expanded",String(!strip.hidden));
    e.currentTarget.textContent=strip.hidden?"Примеры":"Скрыть";
  };
  $("#atmosphere").onclick=()=>{
    const on=$("#atmosphere").getAttribute("aria-checked")!=="true";
    if(tab==="library"&&!dirty){
      draft=structuredClone(S.lcd?.design||initial());
    }
    if(on&&!builtIn(layout().background))layout().background="1";
    layout().atmosphere=on;
    if(tab==="library"&&!dirty){
      if(!draft.city)draft.city="Бишкек";
      post({type:"layoutApply",design:draft});
    } else {
      dirty=true;changeTab("designer");
    }
  };
  function preview() {
    clearTimeout(delay);
    if (!editing()) return;
    const sample = !S.lcd?.design?.enabled || dirty;
    $("#previewInfo").textContent = (sample ? "Пример данных" : "Текущие данные") + " · Перетащите виджет на экране";
    post({type:"layoutPreview", layout:layout(), sample, city:draft.city});
  }
  function queuePreview() {
    clearTimeout(delay);
    delay = setTimeout(preview, 75);
  }
  function position(w, box) {
    const [,width,height] = widgets[w.kind];
    w.scale = Math.min(w.scale, 320/width, 240/height);
    w.x = clamp(w.x,0,320-width*w.scale);
    w.y = clamp(w.y,0,240-height*w.scale);
    Object.assign(box.style,{left:w.x/3.2+"%",top:w.y/2.4+"%",width:width*w.scale/3.2+"%",height:height*w.scale/2.4+"%"});
  }
  function select(kind) {
    selected = kind;
    const w = lookup(kind);
    $("#widgetStyle").hidden = $("#opacityLine").hidden = !w;
    if(w) $("#alpha").textContent=($("#opacity").value=Math.round((w.opacity??1)*100))+"%";
    if (w) {
      $("#styleName").textContent = widgets[kind][0].split(" ")[0];
      $("#widgetColor").value = w.color;
      $("#widgetScale").max = Math.min(1.3,Math.floor(320/widgets[kind][1]*20)/20);
      $("#widgetScale").value = w.scale;
    }
    document.querySelectorAll("[data-kind]").forEach(x => x.classList.toggle("chosen",x.dataset.kind === kind));
  }
  function handles() {
    const host = $("#handles");
    host.replaceChildren();
    for (const w of layout().widgets) {
      const box = document.createElement("button");
      box.dataset.kind = w.kind;
      box.title = widgets[w.kind][0];
      position(w,box);
      box.onpointerdown = e => {
        select(w.kind);
        const ox = w.x, oy = w.y, rect = host.getBoundingClientRect();
        box.setPointerCapture(e.pointerId);
        box.onpointermove = move => {
          w.x = ox + (move.clientX-e.clientX)*320/rect.width;
          w.y = oy + (move.clientY-e.clientY)*240/rect.height;
          if(layout().grid){ w.x=Math.round(w.x/8)*8; w.y=Math.round(w.y/8)*8; }
          position(w,box);
          dirty = true;
          if (performance.now() - (lastPreview || 0) > 60) { preview(); lastPreview = performance.now(); }
        };
        box.onlostpointercapture = () => { box.onpointermove = null; preview(); };
      };
      host.append(box);
    }
  }
  function render() {
    if (!editing()) return;
    const target = $("#widgetList");
    target.replaceChildren();
    for (const [kind,[name]] of Object.entries(widgets)) {
      const row = document.createElement("div");
      row.className = "studioLine"; row.dataset.kind = kind;
      const label = document.createElement("button");
      label.textContent = name;
      label.onclick = () => lookup(kind) ? select(kind) : toggle.click();
      const toggle = document.createElement("button");
      toggle.className = "switch" + (lookup(kind) ? " on" : "");
      toggle.setAttribute("aria-label",name);
      toggle.onclick = () => {
        if (lookup(kind)) {
          layout().widgets = layout().widgets.filter(w=>w.kind!==kind);
          selected = null;
        } else {
          const w = widget(kind);
          if (layout().widgets.some(other=>Math.abs(other.y-w.y)<32 && Math.abs(other.x-w.x)<90)) w.y = 87;
          layout().widgets.push(w); selected = kind;
        }
        dirty = true; render();
      };
      row.append(label,toggle); target.append(row);
    }
    handles();
    select(lookup(selected) ? selected : layout().widgets[0]?.kind);
    $("#scenes").replaceChildren();
    $("#scenes").hidden=!!(layout().atmosphere && builtIn(layout().background));
    for (const [i,name] of ["Сумерки","Северное сияние","Закат"].entries()) {
      const b = document.createElement("button");
      b.title = name;
      b.style.backgroundImage = "url(scenes/"+i+".png)";
      b.className = layout().background===String(i) ? "chosen" : "";
      b.onclick = () => { layout().background=String(i); dirty=true; render(); };
      $("#scenes").append(b);
    }
    const media = $("#mediaBg");
    media.replaceChildren(new Option("Фото, GIF или видео из медиатеки",""), ...(S.lcd?.items||[]).map(it=>new Option(it.name,it.id)));
    media.value = [...media.options].some(o=>o.value===layout().background) ? layout().background : "";
    $("#snapGrid").checked=!!layout().grid;
    $("#handles").classList.toggle("grid",!!layout().grid);
    $("#fade").checked=layout().fade??true;
    weatherPanel();
    $("#weatherSettings").hidden = !lookup("weather") && !(layout().atmosphere && !media.value);
    if (document.activeElement !== $("#weatherCity")) $("#weatherCity").value = draft.city;
    preview();
  }
  function changeTab(name) {
    tab = name;
    weatherPanel();
    document.querySelectorAll("[data-studio]").forEach(b=>{
      $("#"+b.dataset.studio).hidden = b.dataset.studio !== tab;
      b.classList.toggle("on",b.dataset.studio===tab);
    });
    $("#applyLayout").hidden = tab==="library";
    renderLcd();
    if (tab!=="library") {
      anim.stop(); anim = {key:null,stop(){}};
      render();
    }
  }
  document.querySelectorAll("[data-studio]").forEach(b=>b.onclick=()=>changeTab(b.dataset.studio));
  document.querySelectorAll("nav button").forEach(b=>b.addEventListener("click",()=>{
    if (b.dataset.page==="lcd") changeTab(tab);
    else { anim.stop(); anim = {key:null,stop(){}}; }
  }));
  $("#opacity").oninput=e=>{
    lookup(selected).opacity=+e.target.value/100;$("#alpha").textContent=e.target.value+"%";dirty=true;queuePreview();
  };
  for(const [id,key] of [["snapGrid","grid"],["fade","fade"]])
    $("#"+id).onchange=e=>{layout()[key]=e.target.checked;dirty=true;render()};
  function list(items){
    saved=items||{};
    const select=$("#layoutList"),value=select.value;
    select.replaceChildren(new Option("Выбрать оформление…",""),...Object.keys(saved).map(n=>new Option(n,n)));
    select.value=Object.hasOwn(saved,value)?value:"";
    $("#layoutDelete").disabled=!select.value;
  }
  $("#layoutList").onchange=e=>{
    const name=e.target.value;
    $("#layoutDelete").disabled=!name;
    $("#layoutName").value=name;
    if(name){draft=structuredClone(saved[name]);dirty=true;render()}
  };
  $("#layoutStore").onclick=()=>{
    const name=$("#layoutName").value.trim();
    if(!name)return toast("Введите название оформления",true);
    if(Object.keys(saved).some(k=>k.toLowerCase()===name.toLowerCase())&&!confirm("Заменить оформление «"+name+"»?"))return;
    post({type:"layoutStore",name,design:draft,remove:false});
  };
  $("#layoutDelete").onclick=()=>{
    const name=$("#layoutList").value;
    if(name&&confirm("Удалить оформление «"+name+"»?"))post({type:"layoutStore",name,remove:true});
  };
  $("#widgetScale").oninput = e => {
    const w=lookup(selected); w.scale=+e.target.value;
    position(w,$("#handles .chosen")); dirty=true; queuePreview();
  };
  $("#widgetColor").oninput = e => {lookup(selected).color=e.target.value; dirty=true; queuePreview();};
  $("#mediaBg").onchange = e => { if(e.target.value){layout().background=e.target.value;layout().atmosphere=false;dirty=true;render();} };
  $("#mediaLink").onclick = () => changeTab("library");
  $("#weatherCity").oninput = e => {draft.city=e.target.value.trim();dirty=true;queuePreview();};
  $("#resetLayout").onclick = () => { draft.home=defaults(); dirty=true;render(); };
  $("#applyLayout").onclick = () => {
    if (!draft.city && (lookup("weather")||layout().atmosphere)) return toast("Укажите город для погоды",true);
    if (!draft.city) draft.city = "Бишкек";
    post({type:"layoutApply",design:draft});
  };
  // Reuse LCD frames while its preview is visible. Request the next only after the previous reply.
  let motionTimer;
  const moving=()=>!document.hidden && $("#lcd.on") && S.lcd?.design?.enabled &&
    S.lcd.design.home.atmosphere && S.weatherIndex>=8 && S.weatherIndex<20 && (tab==="library" || !dirty);
  window.chrome?.webview?.addEventListener("message",({data:m})=>{
    if(m.type==="tick"){
      S.weatherIndex=m.weatherIndex;
      if(m.weatherIndex>=0)weatherTile($("#weatherThumb"),m.weatherIndex);
    }
    if(m.type==="currentFrame" || m.type==="init" || m.type==="tick"){
      clearTimeout(motionTimer);
      if(moving())motionTimer=setTimeout(()=>{if(moving())post({type:"currentFrame"})},85);
    }
    if(editing() && (m.type==="layoutPreview" || m.type==="currentFrame" && moving())){
      const image=$("#designImage");
      image.style.rotate=m.upsideDown?"180deg":"";
      image.src="data:image/jpeg;base64,"+m.image;
    }
    if ($("#lcd.on") && tab==="library" && S.lcd?.design?.enabled) {
      if(m.type==="tick" && !moving())post({type:"currentFrame"});
      if(m.type==="currentFrame"){
        const box=$("#lcdNowImg");
        if(!box.querySelector("i"))box.replaceChildren(document.createElement("i"));
        box.firstChild.style.rotate=m.upsideDown?"180deg":"";
        box.firstChild.style.backgroundImage="url(data:image/jpeg;base64,"+m.image+")";
        if(S.lcd.design.home.atmosphere && m.weather){
          const [value,label]=m.weather.split("|");
          $("#weatherHint").textContent=value==="—"?S.lcd.design.city+" · "+label:label+" · "+value+" · Включено";
        }
      }
    }
    if(m.type==="layoutList")list(m.layouts);
    if (m.type==="layoutSaved") dirty=false;
    if (m.type==="init") {
      list(m.lcd.layouts);
      const current=m.lcd.design;
      if (!dirty) draft=structuredClone(current||initial());
      weatherPanel();
      $("#lcdStatus").textContent=current?.enabled ? "Конструктор" : "Медиатека · Виджеты выключены";
      render();
    }
    if (m.type==="tick" && editing() && S.lcd?.design?.enabled && !dirty && !moving()) preview();
  });
})();
