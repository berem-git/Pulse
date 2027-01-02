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
  // A single clock for the visible tiles. Never request extra LCD frames for the gallery.
  const visibleTiles=new Set();
  let galleryTimer;
  function paintWeather(canvas,t){
    const ctx=canvas.getContext("2d"), index=+canvas.dataset.sky, row=Math.floor(index/4), ice=galleryIce;
    ctx.clearRect(0,0,320,240);
    t+=index*1.73;
    if(row===4 && !ice){
      if(!banks.src)banks.src="weather/banks.png";
      if(banks.naturalWidth)ctx.drawImage(banks,0,(index%4)*96,320,96,0,144,320,96);
    }
    const herd=S.weatherAnimals && S.weatherSheet.animals?.[+ice][index] || [], sheet=animalSheet(row===3?4:index%4);
    if(row===3){
      const cycle=t%29, age=cycle-(cycle>=22?22:cycle>=13?13:cycle>=6?6:0);
      const glow=age<.12?age/.12:age>1.2?0:Math.exp(-4*(age-.12));
      canvas.previousElementSibling.style.opacity=1-glow;
    }
    const showHerd=()=>{if(sheet.naturalWidth)for(const a of herd)drawAnimal(ctx,sheet,a,t)};
    const falls=row>1 && row<5; // rain and snow fall before the animals
    if(falls)showHerd();
    if(row===2 || row===3){
      for(let layer=0;layer<2;layer++){
        const travel=t*(layer?192:114), len=layer?14:8;
        ctx.strokeStyle=layer?"#d7eeff99":"#bcdeff55";
        ctx.beginPath();
        for(let i=0;i<128;i++){
          if((i%3===0)!==!!layer)continue;
          const x=((i*137+i*i*3-travel*.32)%344+344)%344-10,y=(i*71+travel)%258-16;
          ctx.moveTo(x,y);ctx.lineTo(x-len*.32,y+len);
        }
        ctx.stroke();
      }
      ctx.strokeStyle="#cce9ff";
      for(let i=0;i<12 && !ice;i++){
        const phase=t*1.3+i*.37,r=phase%1*6;
        ctx.globalAlpha=.58-r*.09;ctx.beginPath();
        ctx.ellipse(92+(i*97+Math.floor(phase)*71)%136,154+i*31%74,r,r/4,0,0,Math.PI*2);
        ctx.stroke();
      }
    }else if(row===4){
      ctx.fillStyle="#fff";
      for(let i=0;i<144;i++){
        const size=1.2+i%4*.72;
        const x=(i*73+i*i*11+t*size*2+7*Math.sin(t*.9+i))%336-8,y=(i*109+i*i*7+t*(9+size*8))%248-4;
        ctx.globalAlpha=size>2.5 ? .9 : .55;ctx.beginPath();ctx.arc(x,y,size/2,0,Math.PI*2);ctx.fill();
      }
    }else{
      if(row===1 || row===5){
        const fog=row===5;
        for(let i=0;i<11;i++){
          let x=(i*139+t*(5+i%4*2))%520-190;
          if(fog && i%2===0)x=140-x;
          const y=(fog?103+i*13%50:i*37%80-17)+4*Math.sin(t*.5+i);
          ctx.drawImage(mist,x,y,180,fog?18+i%3*5:42+i%3*8);
        }
      }
      ctx.fillStyle=ice?"#fff":"#fff8d3";
      for(let i=0;i<54;i++){
        const phase=t*(1.5+i%5*.26)+i*4.3,y=152+i*37%83;
        const k=(.5+.5*Math.sin(phase))**3;
        if(k<.05)continue;
        ctx.globalAlpha=(ice?.9:.73)*k;
        if(ice){
          const x=i*61%317,r=2.4*k;
          ctx.fillRect(x-r,y-.5,2*r,1);ctx.fillRect(x-.5,y-r,1,2*r);
        }else ctx.fillRect(177+(i*53%83-41)*(y-90)/150+5*Math.cos(phase),y,3+13*k,1.3);
        if(index===3 && i<32)ctx.fillRect(i*107%317,i*37%83,2,2);
      }
    }
    ctx.globalAlpha=1;
    if(!falls)showHerd();
  }
  // The same as Animal::place in animals.rs and Graphics::animals in panel.rs.
  const sheets=[];
  function animalSheet(light){
    if(!sheets[light]){sheets[light]=new Image();sheets[light].src="weather/animals-"+light+".png"}
    return sheets[light];
  }
  function drawAnimal(ctx,sheet,a,t){
    t-=a.late;
    const rest=(v,n)=>(v%n+n)%n;
    let x,way,look;
    if(a.span){
      const sin=Math.sin(t*a.speed/a.span),cos=Math.cos(t*a.speed/a.span);
      x=a.x+a.span*sin;way=a.span*sin*Math.sign(cos);look=Math.max(-1,Math.min(1,cos*5));
    }else{
      way=rest(t*a.speed,480);look=rest(Math.floor(t*a.speed/480),2)?-1:1;x=a.x+look*(way-240);
    }
    ctx.save();
    ctx.translate(x,a.y-44*a.size);ctx.scale(look*a.size,a.size);
    ctx.imageSmoothingQuality="high";
    ctx.drawImage(sheet,Math.floor(rest(way/a.step,1)*12)%12*128,a.row*96,128,96,-32,0,64,48);
    ctx.restore();
  }
  const banks=new Image();
  const mist=document.createElement("canvas");
  mist.width=180;mist.height=40;
  const haze=mist.getContext("2d");
  haze.scale(90,20);
  const gradient=haze.createRadialGradient(1,1,0,1,1,1);
  gradient.addColorStop(0,"#e3ecff55");gradient.addColorStop(1,"#e3ecff00");
  haze.fillStyle=gradient;haze.fillRect(0,0,2,2);
  function animateGallery(){
    clearTimeout(galleryTimer);
    if(document.hidden || !visibleTiles.size || !$("#lcd.on"))return;
    const now=performance.now();
    for(const tile of visibleTiles){
      if(now-(tile.lastPaint??-Infinity)<75)continue;
      paintWeather(tile,now/1000);
      tile.lastPaint=now;
    }
    galleryTimer=setTimeout(animateGallery,80);
  }
  const tileObserver=new IntersectionObserver(entries=>{
    for(const {target,isIntersecting} of entries){
      if(isIntersecting)visibleTiles.add(target);
      else visibleTiles.delete(target);
    }
    animateGallery();
  });
  document.addEventListener("visibilitychange",animateGallery);
  function weatherTile(tile,index,ice){
    const key=index+(ice?" ice":"");
    if(!S.weatherSheet || tile.dataset.index===key)return;
    const {x,y}=S.weatherSheet, col=index%4,row=Math.floor(index/4);
    const base=row===2?1:row===4?5:row;
    const w=x[col+1]-x[col]-6,h=y[base+1]-y[base]-6;
    tile.style.backgroundSize=(100*x[4]/w)+"% "+(100*y[6]/h)+"%";
    tile.style.backgroundPosition=(100*(x[col]+3)/(x[4]-w))+"% "+(100*(y[base]+3)/(y[6]-h))+"%";
    tile.style.backgroundImage=ice?"url(weather/winter.png)":""; // the same grid, frozen
    tile.dataset.index=key;
    tile.title=conditions[row]+" · "+times[col];
  }
  let galleryIce=false;
  const gallery=[]; // per landscape: [figure, tile, storm base]
  function showSeason(ice){
    galleryIce=ice;
    $("#weatherSeason").childNodes.forEach((b,i)=>{b.classList.toggle("on",!!i===ice);b.setAttribute("aria-pressed",String(!!i===ice))});
    gallery.forEach(([,tile,base],i)=>{
      weatherTile(tile,i,ice);
      if(base){weatherTile(base,i-4,ice);base.removeAttribute("title")}
    });
    markCurrent();
  }
  // The color the board has now.
  function showColor(){
    const box=$("#weatherColor"),color=S.weatherRgb && S.weatherColor;
    box.hidden=!color;
    if(color)box.firstChild.style.setProperty("--c",color);
  }
  function markCurrent(){
    gallery.forEach(([figure],i)=>figure.classList.toggle("now",i===S.weatherIndex && galleryIce===!!S.weatherIce));
  }
  $("#weatherSeason").childNodes.forEach((b,i)=>b.onclick=()=>showSeason(!!i));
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
    $("#weatherAnimals").hidden=!on;
    $("#animalsOn").classList.toggle("on",!!S.weatherAnimals);
    $("#animalsOn").setAttribute("aria-checked",String(!!S.weatherAnimals));
    $("#weatherLighting").hidden=!on || S.rgbAvailable===false || typeof S.weatherRgb!=="boolean";
    const rgb=$("#weatherRgb");
    rgb.disabled=!applied;
    rgb.classList.toggle("on",applied && S.weatherRgb);
    rgb.setAttribute("aria-checked",String(applied && S.weatherRgb));
    $("#weatherRgbHint").textContent=!applied ? "Сначала примените фон на экране" :
      S.weatherRgb ? "При смене фона на обычный вернётся прежняя подсветка" :
      "Плата светит цветом неба, кулеры — цветом озера. Меняется вместе с погодой и временем суток";
    showColor();
    const city=current?.city||"Бишкек";
    $("#weatherHint").textContent=library ?
      (on ? city+" · Включено · Погода и время суток меняют пейзаж" : "Включить пейзаж в конструкторе · "+city) :
      (dirty ? "Чтобы сохранить, нажмите «Применить» внизу" : city+" · "+(on?"Погода и время суток":"Без погодных эффектов"));
    const strip=$("#weatherStrip");
    weatherTile($("#weatherThumb"), S.weatherIndex>=0 ? S.weatherIndex : 0, S.weatherIndex>=0 && S.weatherIce);
    if(!gallery.length && S.weatherSheet){
      for(let i=0;i<24;i++){
        const figure=document.createElement("figure"), tile=document.createElement("span");
        const base=i>=12 && i<16 && document.createElement("i");
        if(base)tile.append(base);
        weatherTile(tile,i);
        gallery.push([figure,tile,base]);
        const canvas=document.createElement("canvas");
        canvas.width=320;canvas.height=240;canvas.dataset.sky=i;
        tile.append(canvas);
        tileObserver.observe(canvas);
        figure.append(tile,tile.title);
        strip.append(figure);
      }
      showSeason(false);
    }
  }
  $("#animalsOn").onclick=()=>post({type:"weatherAnimals",enabled:!S.weatherAnimals});
  $("#weatherRgb").onclick=()=>post({type:"weatherRgb",enabled:!S.weatherRgb});
  $("#weatherExamples").onclick=e=>{
    const strip=$("#weatherStrip");
    strip.hidden=!strip.hidden;
    if(!strip.hidden)showSeason(S.weatherIndex>=0 && !!S.weatherIce);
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
    $("#lcdChangedText").textContent = dirty ? "Макет изменён, на экране его ещё нет." : S.lcd?.design?.enabled ? "Этот макет сейчас на экране." : "Виджеты выключены. «Применить» покажет этот макет на экране.";
    $("#lcdReset").hidden = !dirty;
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
  $("#lcdReset").onclick = () => { dirty=false; draft=structuredClone(S.lcd?.design||initial()); render(); };
  $("#applyLayout").onclick = () => {
    if (!draft.city && (lookup("weather")||layout().atmosphere)) return toast("Укажите город для погоды",true);
    if (!draft.city) draft.city = "Бишкек";
    post({type:"layoutApply",design:draft});
  };
  // Reuse LCD frames while its preview is visible. Request the next only after the previous reply.
  let motionTimer;
  const previews=new Set();
  const previewVisible=()=>!document.hidden && previews.has(tab==="library"?$("#lcdNowImg"):$("#designScreen"));
  const moving=()=>previewVisible() && $("#lcd.on") && S.lcd?.design?.enabled &&
    S.lcd.design.home.atmosphere && S.weatherIndex>=0 && S.weatherIndex<24 && (tab==="library" || !dirty);
  const previewObserver=new IntersectionObserver(entries=>{
    for(const {target,isIntersecting} of entries){
      if(isIntersecting)previews.add(target);
      else previews.delete(target);
    }
    if(moving())post({type:"currentFrame"});
  });
  previewObserver.observe($("#lcdNowImg"));
  previewObserver.observe($("#designScreen"));
  window.chrome?.webview?.addEventListener("message",({data:m})=>{
    if(m.type==="tick"){
      S.weatherIndex=m.weatherIndex;
      S.weatherIce=m.weatherIce;
      S.weatherColor=m.weatherColor;
      showColor();
      if(m.weatherIndex>=0)weatherTile($("#weatherThumb"),m.weatherIndex,m.weatherIce);
      markCurrent();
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
      if(m.type==="tick" && previewVisible() && !moving())post({type:"currentFrame"});
      if(m.type==="currentFrame"){
        const box=$("#lcdNowImg");
        if(!box.querySelector("i"))box.replaceChildren(document.createElement("i"));
        box.firstChild.style.rotate=m.upsideDown?"180deg":"";
        box.firstChild.style.backgroundImage="url(data:image/jpeg;base64,"+m.image+")";
        if(S.lcd.design.home.atmosphere && m.weather){
          const [value,label]=m.weather.split("|");
          $("#weatherHint").textContent=value==="—"?S.lcd.design.city+" · "+label:label+" · "+value+(S.weatherIce?" · Снег и лёд":"")+" · Включено";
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
    if (m.type==="tick" && previewVisible() && editing() && S.lcd?.design?.enabled && !dirty && !moving()) preview();
  });
})();
