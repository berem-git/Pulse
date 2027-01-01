// The catalogue of films: for the desktop («Живые обои», wallpaper.js) and for the screen of the AIO.
window.films=(()=>{
  const {node,button,tile}=window.look,all=[];
  // One film is downloaded at a time, for whichever of the two: `coming` is its page. The number of a request is never used twice.
  let coming="",request=0;
  // Where films come from: motionbgs.com and, only for the screen of the AIO, the server of Thermalright. Only the first has sections to hide and a search.
  const SOURCES=[["motion","MotionBGs"],["themes","Thermalright"]],THEMES=[["","Все"],["a","Технологии"],["b","Приборы"],["c","Неон"],["d","Космос и природа"],["e","Светлые"]];
  const theme=film=>film.page.startsWith("theme-");
  // The sections of the site worth a button. A cat is not always marked as an animal.
  const KINDS=[["anime","Аниме"],["games","Игры"],["girl","Девушки"],["car","Машины"],["animal","Животные"],["cat","Коты"],["dog","Собаки"],["nature","Природа"],["space","Космос"],["fantasy","Фэнтези"],["superhero","Супергерои"],["holiday","Праздники"]],PARTS={animal:["animal","cat","dog"]};
  // What is hidden, in both catalogues, and the kinds of the films seen so far: the site is not asked twice about one.
  const saved=(key,empty)=>{try{return JSON.parse(localStorage.getItem(key))??empty}catch{return empty}};
  const hidden=new Set(saved("filmHidden",[])),tags=new Map(saved("filmTags",[])),asking=new Set(),failed=new Set();
  const hides=film=>[...hidden].some(kind=>(PARTS[kind]??[kind]).some(tag=>tags.get(film.page)?.includes(tag)));
  function hide(kind,on){
    on?hidden.add(kind):hidden.delete(kind);localStorage.setItem("filmHidden",JSON.stringify([...hidden]));
    for(const render of all)render();
  }
  // Without a picture there is a sign of what it is.
  function filmTile(title,picture,on,action,note){
    const b=tile(title,picture||"none",on,action);
    if(!picture)b.querySelector("i").replaceChildren(node("span",note==="Сайт"?"www":note,"wallSign"));
    b.append(node("small",note));return b;
  }
  // A film is looked at before it is taken. The site has a small copy of each, about 1 MB, next to its picture.
  const dialog=node("dialog","","filmLook"),video=node("video"),sign=node("p"),name1=node("b"),about=node("small"),take=button("",null,"primary"),close=button("Закрыть",()=>dialog.close());
  {
    const stage=node("div","","filmStage"),foot=node("div","","studioLine"),text=node("div");
    Object.assign(video,{muted:true,loop:true,autoplay:true,playsInline:true});
    text.append(name1,about);foot.append(text,close,take);stage.append(video,sign);dialog.append(stage,foot);document.body.append(dialog);
    name1.id="filmLookName";dialog.setAttribute("aria-labelledby",name1.id);
    video.onplaying=()=>sign.hidden=true;
    video.onerror=()=>{if(dialog.open)sign.replaceChildren("Просмотр не загрузился. Установить ролик всё равно можно.")};
    dialog.onclick=event=>{if(event.target===dialog)dialog.close()}; // beside it
    dialog.onclose=()=>{video.removeAttribute("src");video.load()}; // nothing is downloaded any more
  }
  function preview(film,{on,act},hint,screen,press){
    name1.textContent=film.title;about.textContent=theme(film)?"Сделано под размер экрана, ничего не обрежется.":hint;dialog.classList.toggle("aio",!!screen);
    take.textContent=on?"Уже включено":act;take.disabled=on;take.onclick=()=>{dialog.close();press(film)};
    sign.hidden=false;sign.replaceChildren(loading("Загружаю просмотр…"));
    video.poster=film.picture;video.src=film.preview||film.picture.replace(/\/i\/c\/\d+x\d+/,"").replace(/(\.\d+x\d+)?\.\w+$/,".960x540.mp4");
    dialog.showModal();
  }
  // A theme has no picture: its tile shows the film, still until the mouse or the keyboard is on it.
  function live(b,film){
    const v=node("video"),stop=()=>v.pause(),play=()=>v.play().catch(()=>{});
    Object.assign(v,{muted:true,loop:true,playsInline:true,preload:"auto",src:film.preview+"#t=1"});
    b.onmouseenter=b.onfocus=play;b.onmouseleave=b.onblur=stop;b.querySelector("i").replaceChildren(v);
  }
  // `look(film)`: { on, text, busy, act } of its tile and of the button that takes it. `free()`: another one may be taken. `hint`: what the preview tells.
  function catalog({note:words1,rights,look,free=()=>true,hint,screen,press}){
    const box=node("div","","card entries lookMod films");
    // What was found so far, the page after it and the request that is waited for.
    let films=[],next=null,mine=0,searching=false,adding=false,problem="",asked=false,source="motion";
    const chosen=new Set(); // the sections that are shown, none: all of them
    function find(more){
      searching=true;adding=!!more;problem="";mine=++request;if(!more)failed.clear();
      const first=source!=="motion"?{}:chosen.size?{path:[...chosen].map(id=>"/tag:"+id+"/").join(" ")}:{words:words.value};
      post({type:"wallFind",request:mine,source,kind:[...chosen].join(""),width:S.lcd?.width,height:S.lcd?.height,...more??first});render();
    }
    // A press adds a section or takes it away, "" takes all away. What is shown is not hidden, and the other way round.
    function show(id){
      if(!id)chosen.clear();
      else if(!chosen.delete(id)){chosen.add(id);if(hidden.has(id))hide(id,false)}
      words.value="";find();
    }
    function from(id){source=id;films=[];next=null;tiles.clear();found.replaceChildren();credit();show("")}
    const row=cls=>node("div","","filmKinds"+cls),origin=row(""),kinds=row(""),hiding=row(" filmHide"),groups=row(""),told=node("small","","filmTold");
    for(const [box,title,rows] of [[origin,"Источник",SOURCES],[kinds,"Показать",[["","Всё"],...KINDS]],[hiding,"Скрыть",KINDS],[groups,"Показать",THEMES]]){
      box.setAttribute("role","group");box.setAttribute("aria-label",title);box.append(node("span",title));
      for(const [id,text] of rows){
        const b=button(text,box===origin?()=>from(id):box!==hiding?()=>show(id):()=>{const on=!hidden.has(id);hide(id,on);if(on&&chosen.has(id))show(id)},"");
        b.type="button";b.dataset.kind=id;box.append(b);
      }
    }
    // Built once: the search field keeps its text and the cursor.
    const words=node("input","","inp"),search=node("form","","studioLine wallAdd"),go=button("",null),found=node("div","","lookGrid"),empty=node("p","","diskNote"),further=node("div","","studioLine"),more=button("",()=>find({path:next})),note=node("small");
    const site=(name,url)=>button(name+" ↗",()=>window.open(url,"_blank","noopener"),"lookLink");
    function credit(){
      note.replaceChildren(...source==="motion"?[words1,site("motionbgs.com","https://motionbgs.com/"),node("span",rights)]:
        ["Анимации Thermalright, уже в размере вашего экрана. Приходят с сервера производителя без шифрования: по-другому он не умеет."]);
    }
    {
      const head=node("div","","toolRow"),text=node("div");go.type="submit";more.type="button";
      credit();
      text.append(node("b","Каталог"),note);head.append(text);
      words.type="search";words.placeholder="Что искать: rain, space, cat";words.setAttribute("aria-label","Поиск по каталогу, на английском");
      search.onsubmit=event=>{event.preventDefault();chosen.clear();find()};search.append(words,go);
      further.append(more);told.setAttribute("role","status");box.append(head,origin,search,kinds,hiding,groups,told,found,empty,further);
    }
    // A tile stays the same element for as long as its film is in view: rebuilt ones made the page jump.
    const tiles=new Map();
    function render(){
      const motion=source==="motion",sift=motion&&!!hidden.size;search.hidden=kinds.hidden=hiding.hidden=!motion;groups.hidden=motion;origin.hidden=!screen;
      const unknown=sift?films.filter(film=>!tags.has(film.page)):[],ask=unknown.map(film=>film.page).filter(page=>!failed.has(page)).slice(0,60);
      if(ask.length&&asked&&!asking.size){ // the rest after the answer: several sections are hundreds of films
        for(const page of ask)asking.add(page);post({type:"wallTags",pages:ask});
      }
      let out=0;
      for(const film of films){
        let b=tiles.get(film.page);
        if(!b){b=filmTile(film.title,film.picture,false,()=>preview(film,look(film),hint,screen,press),theme(film)?"":"Видео");tiles.set(film.page,b);found.append(b)}
        const {on,text,busy}=look(film),down=coming===film.page;
        b.hidden=sift&&(!tags.has(film.page)||hides(film));if(b.hidden)out++;
        b.classList.toggle("on",on);b.setAttribute("aria-pressed",String(on));b.disabled=!!coming||!free()||theme(film)&&!film.ready;wait(b,down||!!busy||theme(film)&&film.ready===undefined);
        if(film.ready&&!b.querySelector("video"))live(b,film);
        b.lastChild.textContent=down?"Скачиваю…":film.ready===false?"Не загрузилась":text;
      }
      go.disabled=more.disabled=searching;
      for(const b of origin.querySelectorAll("button")){const on=b.dataset.kind===source;b.classList.toggle("on",on);b.setAttribute("aria-pressed",String(on))}
      for(const b of [...kinds.querySelectorAll("button"),...groups.querySelectorAll("button")]){const id=b.dataset.kind,on=id?chosen.has(id):!chosen.size&&!words.value;b.classList.toggle("on",on);b.setAttribute("aria-pressed",String(on));wait(b,on&&searching&&!adding)}
      for(const b of hiding.querySelectorAll("button")){const on=hidden.has(b.dataset.kind);b.classList.toggle("on",on);b.setAttribute("aria-pressed",String(on))}
      const lost=unknown.filter(film=>failed.has(film.page)).length,checked=unknown.length-lost;
      told.hidden=!out;wait(told,!!checked,checked?"Проверяю, что на роликах: "+checked+"…":"Скрыто: "+(out-lost)+(lost?", не удалось проверить: "+lost:""));
      wait(go,searching&&!adding&&!chosen.size,searching&&!adding&&!chosen.size?"Ищу…":"Найти");
      wait(more,searching&&adding,searching&&adding?"Загружаю…":"Показать ещё");
      further.hidden=!next;
      empty.textContent=problem||(films.length?out===films.length&&!checked?"Всё найденное скрыто."+(next?" Нажмите «Показать ещё» или уберите часть фильтров.":" Уберите часть фильтров."):"":searching?"Загружаю каталог…":"Ничего не нашлось. Сайт понимает запросы на английском.");
      empty.hidden=!empty.textContent;wait(empty,searching&&!films.length&&!problem);
    }
    window.chrome?.webview?.addEventListener("message",({data:m})=>{
      if(m.type==="wallTheme"){const film=films.find(film=>film.page===m.page);if(film){film.ready=m.ok;render()}return}
      if(m.type!=="wallFound"||m.request!==mine)return;
      searching=false;problem=m.error??"";
      if(!m.error&&!adding){films=[];tiles.clear();found.replaceChildren()}
      if(!m.error){films.push(...m.films.filter(film=>!films.some(old=>old.page===film.page)));next=m.next}
      render();
    });
    all.push(render);
    return {box,render,open(){
      if(!window.chrome?.webview){ // a plain browser: an example
        films=["Rainy Forest","Tokyo Midnight Rain","Trico: The Last Guardian","Phantom Blade Zero","Elaina Cozy Morning"].map(title=>({title,page:"/"+title.toLowerCase().replace(/[^a-z]+/g,"-"),picture:""}));next="/2/";for(const film of films)tags.set(film.page,/Elaina|Trico/.test(film.title)?["anime","games"]:["nature"]);render();
      }else if(!asked){asked=true;find()}
    }};
  }
  // `screen`: for the AIO, otherwise it becomes the wallpaper.
  function load(film,screen){
    coming=film.page;post({type:"wallLoad",page:film.page,title:film.title,screen});for(const render of all)render();
  }
  window.chrome?.webview?.addEventListener("message",({data:m})=>{
    if(m.type==="wall"){coming=m.loading;for(const render of all)render()}
    if(m.type==="wallTags"){
      const known=new Set(KINDS.map(([id])=>id));
      for(const page of m.pages){asking.delete(page);m.tags[page]?tags.set(page,m.tags[page].filter(tag=>known.has(tag))):failed.add(page)}
      localStorage.setItem("filmTags",JSON.stringify([...tags].slice(-4000)));
      for(const render of all)render();
    }
  });

  /* ---------- the screen of the AIO ---------- */
  // shortcut: a film of the library is known by its name, keep its page in LcdItem if two films ever share one.
  const name=film=>film.title.slice(0,60).trim(),own=film=>S.lcd?.items?.find(item=>item.name===name(film));
  let making=null; // the film that becomes frames: { page, text }
  const screen=catalog({
    note:"Бесплатные видео с сайта ",
    rights:". Права на видео принадлежат авторам. Пока анимация скачивается и готовится, не закрывайте окно Pulse.",
    free:()=>!making,
    look(film){
      const item=own(film),on=!!item&&S.lcd.current===item.id,busy=making?.page===film.page;
      return {on,busy,act:item?"Включить":"Установить",text:busy?making.text:on?"На экране":item?"Уже в медиатеке":"Посмотреть"};
    },
    screen:true,hint:"Так ролик ляжет на экран водянки: края обрезаны.",
    press(film){const item=own(film);item?post({type:"lcdPlay",id:item.id}):theme(film)?put(film,film.preview):load(film,true)}
  });
  $("#library").append(screen.box);
  // The page may have been opened anew while a film was on its way.
  $('nav [data-page="lcd"]').addEventListener("click",()=>{post({type:"wall"});screen.open()});
  async function put(film,url){
    const show=text=>{if(making?.text!==text){making={page:film.page,text};screen.render()}};
    show("Готовлю для экрана…");
    try{
      const answer=await fetch(url??"https://lcd.local/film.mp4",{cache:"no-store"});
      if(!answer.ok)throw new Error("видео не открывается");
      const file=new File([await answer.blob()],name(film)+".mp4",{type:"video/mp4"});
      if(!url)post({type:"lcdTaken"});
      await lcdAdd(file,part=>show("Готовлю для экрана: "+Math.round(part*100)+" %"));
    }catch(e){toast("Не получилось: "+e.message,true)}
    making=null;screen.render();
  }
  window.chrome?.webview?.addEventListener("message",({data:m})=>{
    if(m.type==="lcdFilm")put(m);
    if(m.type==="init")screen.render();
  });
  return {catalog,load,tile:filmTile};
})();
