(() => {
  let folder=0, mode="tree", extension=null, page=0, busy=false, debounce, last, activeDrive;
  // One colour for every kind of file, in the map, the list of types and the table.
  const kinds=[
    ["Видео","#b8498a",/^\.(mp4|mkv|avi|mov|webm|wmv|m2ts|ts|flv|bik|bk2|usm)$/],
    ["Изображения","#2f8f5b",/^\.(jpe?g|png|gif|webp|bmp|tiff?|heic|avif|svg|ico|psd|raw|cr2|nef|arw|dng|dds|tga|ktx2?)$/],
    ["Звук","#a8842a",/^\.(mp3|flac|wav|ogg|opus|m4a|aac|wma|wem|bnk|fsb|bank)$/],
    ["Архивы и образы","#c0622d",/^\.(zip|rar|7z|gz|xz|zst|tar|bz2|iso|img|vhdx?|vmdk|vdi|wim|esd|cab|msix|appx|jar|whl)$/],
    ["Программы","#3f74cf",/^\.(exe|dll|sys|msi|msp|ocx|cpl|drv|node|pyd|so|lib|pdb|rlib|mui|winmd|efi)$/],
    ["Данные игр","#8a55d6",/^\.(pak|ucas|utoc|vpk|bsa|ba2|rpf|forge|assets|ress|resource|bundle|unity3d|cas|cat|wad|big|dat|bin|data|archive|psarc|arc|upk|uasset|ubulk)$/],
    ["Документы и код","#17899b",/^\.(pdf|docx?|xlsx?|pptx?|txt|md|csv|json|xml|html?|css|jsx?|tsx?|py|rs|cs|cpp|c|h|java|go|php|sql|ya?ml|log|epub|fb2|djvu)$/],
  ];
  const extensionOf=name=>/.\.[^.]+$/.test(name)||/^\.[^.]+$/.test(name)?name.slice(name.lastIndexOf(".")).toLowerCase():"";
  const kind=extension=>kinds.find(k=>k[2].test(extension))||["Прочее","#64667f"];
  const number=n=>n.toLocaleString("ru-RU");
  function bytes(n) {
    const units=["Б","КБ","МБ","ГБ","ТБ","ПБ"];
    let i=0;
    while(n>=1024 && i<units.length-1) {n/=1024;i++;}
    return n.toLocaleString("ru-RU",{maximumFractionDigits:1})+" "+units[i];
  }
  function button(label, action, title) {
    const b=document.createElement("button");
    b.textContent=label; b.onclick=action; b.title=title||label;
    return b;
  }
  const status=text=>$("#diskStatus").title=$("#diskStatus").textContent=text;
  let summary, target;
  const menu=$("#diskMenu"), dialog=$("#diskRename"), input=dialog.querySelector("input");
  let copyPage=0,copyEdit=false,skipped=0;
  function clearCopies(){
    $("#copyData").replaceChildren();$("#copies").open=false;
    $("#copyInfo").textContent="Поиск по всему просканированному пути. Перед удалением проверьте, нужна ли копия программе.";
  }
  $("#copySearch").onclick=()=>{
    scanning(true);
    $("#copyData").replaceChildren();
    status("Поиск дубликатов…");
    post({type:"copySearch",minimum:Number($("#copySize").value)*1048576});
  };
  function showCopies(r){
    copyPage=r.page;
    const data=$("#copyData");data.replaceChildren();
    $("#copyInfo").textContent="Групп "+number(r.count)+" · Лишние копии "+bytes(r.bytes)+" · Пропущено "+number(skipped);
    for(const g of r.groups){
      const block=el("div","copyGroup");
      const label=document.createElement("b");label.textContent=bytes(g.rows[0].bytes)+" × "+number(g.count);
      block.append(label);
      for(const file of g.rows){
        const row=el("div","copyRow");
        row.append(button(file.path,()=>select(file),"Показать в Проводнике"),button("В корзину…",()=>{target=file;copyEdit=true;edit("copyRecycle")}));
        block.append(row);
      }
      if(g.count>g.rows.length)block.append("Показаны первые 100 файлов группы.");
      data.append(block);
    }
    if(r.pages>1){
      const pages=el("div","studioLine");
      const move=page=>post({type:"copyPage",page});
      if(r.page)pages.append(button("←",()=>move(r.page-1)));
      pages.append((r.page+1)+" / "+r.pages);
      if(r.page+1<r.pages)pages.append(button("→",()=>move(r.page+1)));
      data.append(pages);
    }
  }
  function scan(path) {
    if(busy || !path) return;
    clearTimeout(debounce);
    clearCopies();activeDrive=path;last=summary=null;
    scanning(true);
    post({type:"diskScan",drive:path});
  }
  function scanning(on,editing=false) {
    busy=on;wait($("#diskStatus"),on);
    $("#diskStop").hidden=!on||editing;
    $("#diskScan").disabled=on||!activeDrive;
    $("#diskResults").inert=on;
    $("#diskFolder").disabled=on;
    document.querySelectorAll("#volumes button").forEach(b=>b.disabled=on);
  }
  function query(p=0) {
    clearTimeout(debounce);
    if (busy || !summary) return;
    post({type:"diskQuery",folder,mode,extension,page:p,sort:$("#diskSort").value,text:$("#diskSearch").value.trim()});
  }
  let menuScroll;
  function showMenu(item,x,y) {
    menuScroll=$("main").scrollTop;
    target=item;
    menu.querySelector("strong").textContent=item.name;
    menu.title=item.path;
    menu.showPopover();
    menu.style.left=Math.max(8,Math.min(x,innerWidth-menu.offsetWidth-8))+"px";
    menu.style.top=Math.max(8,Math.min(y,innerHeight-menu.offsetHeight-8))+"px";
    menu.querySelector("button").focus({preventScroll:true});
  }
  function context(node,item) {
    if(item.id>0) node.oncontextmenu=e=>{
      e.preventDefault();
      showMenu(item,e.clientX,e.clientY);
    };
  }
  function edit(action,name) {
    scanning(true,true);
    status(action==="rename"?"Переименование…":"Удаление…");
    post({type:"diskEdit",action,id:target.id,path:target.path,name});
  }
  menu.onclick=e=>{
    const action=e.target.dataset.action;
    if(!action)return;
    menu.hidePopover();
    if(action==="rename"){
      dialog.querySelector("p").textContent=target.path;
      input.value=target.name;
      dialog.showModal();
      input.focus();
      const dot=input.value.lastIndexOf(".");
      input.setSelectionRange(0,target.files<0 && dot>0?dot:input.value.length);
    } else if(action==="recycle") edit(action);
    else post({type:action==="copy"?"diskCopy":"diskShow",id:target.id});
  };
  dialog.querySelector(".ghost").onclick=()=>dialog.close();
  dialog.querySelector("form").onsubmit=e=>{
    e.preventDefault();
    dialog.close();
    if(input.value!==target.name) edit("rename",input.value);
  };
  $("main").addEventListener("scroll",()=>{if(menuScroll!==$("main").scrollTop)menu.hidePopover()});
  window.addEventListener("resize",()=>menu.hidePopover());
  function open(id,view,ext=null) {
    folder=id; mode=view; extension=ext;
    $("#diskSearch").value="";
    $("#diskSort").value="size";
    document.querySelectorAll("[data-disk]").forEach(b=>b.classList.toggle("on",mode===b.dataset.disk));
    query();
  }
  function select(item) {
    if (item.id===-1) open(folder,"files",item.extension);
    else if (item.files>=0) open(item.id,"tree");
    else post({type:"diskShow",id:item.id});
  }
  const color=item=>item.id>=0&&item.files>=0?"#4b4d68":kind(item.id===-1?item.extension:extensionOf(item.name))[1];
  function map(result) {
    const host=$("#diskMap");
    host.replaceChildren();
    if(!result.total){host.hidden=true;return;}
    host.hidden=false;
    const parts=document.createDocumentFragment();
    // What is too small for the map: named at the top, bare ground inside a folder.
    const filled=(items,total)=>{
      const rest=total-items.reduce((sum,t)=>sum+t.bytes,0);
      return rest>0?[...items,{id:-2,name:"Остальные",bytes:rest}]:items;
    };
    const width=host.clientWidth,height=host.clientHeight;
    if(!width||!height) return;
    // Recursively divide along the longer side, balancing the summed file sizes.
    function split(items,x,y,w,h,total,folder) {
      if(w<2||h<2) return;
      if(items.length===1) {
        const t=items[0];
        if(t.id===-2&&folder) return;
        if(folder) t.path=folder+(folder.endsWith("\\")?"":"\\")+t.name;
        const inside=t.inside?.length&&w>12&&h>12, base=t.id===-2?"#33354a":color(t);
        const b=button("",()=>t.id===-2?$("#diskRows").scrollIntoView({block:"nearest"}):select(t),
          (t.path||t.name)+" · "+bytes(t.bytes));
        Object.assign(b.style,{left:x+"px",top:y+"px",width:w+"px",height:h+"px"});
        const title=w>50&&h>(inside?44:22);
        if(inside) b.className="inside";
        else b.style.background="linear-gradient(145deg,"+base+","+base+"b8)";
        if(title) {
          const name=document.createElement("b");name.textContent=t.name;b.append(name);
          if(inside?w>150:h>46){ const value=document.createElement("span");value.textContent=bytes(t.bytes);b.append(value); }
        }
        if(folder!==here) b.tabIndex=-1; // the table leads there too
        context(b,t);
        parts.append(b);
        if(inside) {
          const top=title?20:2;
          split(filled(t.inside,t.bytes),x+2,y+top,w-4,h-top-2,t.bytes,t.path);
        }
        return;
      }
      let sum=items[0].bytes,k=1;
      while(k<items.length-1 && Math.abs(sum+items[k].bytes-total/2)<Math.abs(sum-total/2)) sum+=items[k++].bytes;
      const f=sum/total, horiz=w>=h;
      split(items.slice(0,k),x,y,horiz?w*f:w,horiz?h:h*f,sum,folder);
      split(items.slice(k),x+(horiz?w*f:0),y+(horiz?0:h*f),horiz?w*(1-f):w,horiz?h:h*(1-f),total-sum,folder);
    }
    const here=result.tiles[0]?.inside?result.trail.at(-1).path:"";
    split(filled(result.tiles.filter(t=>t.bytes>0),result.total),0,0,width,height,result.total,here);
    host.append(parts);
  }
  function types(list) {
    const host=$("#diskTypes");
    host.hidden=!list.length;
    host.replaceChildren();
    if(!list.length)return;
    host.innerHTML="<h3>Типы файлов</h3>";
    const all=last.trail.at(-1).bytes;
    for(const t of list) {
      const row=button("",()=>select(t),kind(t.extension)[0]+" · "+number(t.files)+" файлов");
      row.innerHTML="<i></i><b></b><span></span><em></em>";
      const [mark,name,share,size]=row.children;
      mark.style.background=color(t);name.textContent=t.name;
      share.textContent=(all?100*t.bytes/all:0).toLocaleString("ru-RU",{maximumFractionDigits:1})+" %";
      size.textContent=bytes(t.bytes);
      host.append(row);
    }
    const legend=el("div","diskLegend");
    for(const [name,shade] of [...kinds,kind("")]) {
      const item=document.createElement("span"),mark=document.createElement("i");
      mark.style.background=shade;item.append(mark,name);legend.append(item);
    }
    host.append(legend);
  }
  function render(r) {
    last=r;page=r.page;
    $("#diskResults").hidden=false;
    const trail=$("#trail");
    trail.replaceChildren();
    for (const node of r.trail) {
      if(trail.childNodes.length)trail.append("›");
      trail.append(button(node.name,()=>open(node.id,"tree"),node.path));
    }
    if(extension!==null) trail.append(button((extension||"Без расширения")+" ×",()=>open(folder,"types")));
    types(r.types||[]);
    map(r);
    $("#diskCount").textContent=number(r.count)+" объектов · "+bytes(r.total);
    const host=$("#diskRows");
    host.innerHTML='<div class="diskRow"><span>Название</span><span>Доля</span><span>Файлов</span><span>Размер</span><span>Изменён</span><span></span></div>';
    if(!r.count)host.append(el("div","empty","Здесь ничего нет"));
    for (const t of r.rows) {
      const row=el("div","diskRow");
      const name=button(t.name,()=>select(t),t.path||t.name);
      const mark=document.createElement("i");mark.style.background=color(t);name.prepend(mark);
      const bar=el("div","diskBar","<em></em>");
      const share=r.total?100*t.bytes/r.total:0;
      bar.firstChild.style.width=share+"%";bar.title=share.toFixed(2)+"%";
      const count=document.createElement("span");count.textContent=t.files<0?"—":number(t.files);
      const size=document.createElement("b");size.textContent=bytes(t.bytes);
      const changed=document.createElement("span");
      if(t.changed){const at=new Date(t.changed*1000);changed.textContent=at.toLocaleDateString("ru-RU");changed.title=at.toLocaleString("ru-RU")}
      row.append(name,bar,count,size,changed);
      if(t.id>0){
        context(row,t);
        row.append(button("⋯",e=>{
          const rect=e.currentTarget.getBoundingClientRect();
          showMenu(t,rect.left,rect.bottom);
        },"Действия с объектом"));
      }
      host.append(row);
    }
    $("#diskPages").hidden=r.pages<=1;
    $("#diskPages span").textContent=(page+1)+" / "+r.pages;
    $("#diskPrev").disabled=page===0;$("#diskNext").disabled=page+1===r.pages;
  }
  new ResizeObserver(()=>{if(last) map(last)}).observe($("#diskMap"));
  $('nav [data-page="disks"]').addEventListener("click",()=>post({type:"diskVolumes"}));
  $("#diskStop").onclick=()=>post({type:"diskStop"});
  $("#diskFolder").onclick=()=>post({type:"diskPick"});
  $("#diskScan").onclick=()=>scan(activeDrive);
  $("#diskSort").onchange=()=>query();
  $("#diskSearch").oninput=()=>{clearTimeout(debounce);debounce=setTimeout(()=>query(),60)};
  $("#diskPrev").onclick=()=>query(page-1);
  $("#diskNext").onclick=()=>query(page+1);
  document.querySelectorAll("[data-disk]").forEach(b=>b.onclick=()=>open(folder,b.dataset.disk));
  window.chrome?.webview?.addEventListener("message",({data:m})=>{
    if(m.type==="volumes"){
      const host=$("#volumes");host.replaceChildren();
      for(const drive of m.drives){
        const b=button("",()=>{if(drive.path!==activeDrive||!summary)scan(drive.path)},"Сканировать "+drive.path+" · Всего "+bytes(drive.size));
        b.className="card";b.disabled=busy;b.dataset.drive=drive.path;
        b.classList.toggle("active",drive.path===activeDrive);
        b.innerHTML="<strong></strong> <span></span><i><em></em></i><small></small><small></small>";
        b.querySelector("strong").textContent=drive.path.slice(0,2);
        b.querySelector("span").textContent=drive.label||"Локальный диск";
        b.querySelector("em").style.width=(100-100*drive.free/drive.size)+"%";
        const [used,free]=b.querySelectorAll("small");
        used.textContent="Занято "+bytes(drive.size-drive.free)+" из "+bytes(drive.size);
        free.textContent="Свободно "+bytes(drive.free);
        host.append(b);
      }
    }
    if(m.type==="copyProgress") status("Сравнение файлов · "+number(m.n));
    if(m.type==="copyError"){scanning(false);status(m.message)}
    if(m.type==="copies"){
      scanning(false);skipped=m.skipped??skipped;showCopies(m.result);
      status(activeDrive+" · "+bytes(summary.bytes)+" · Файлов "+number(summary.files));
    }
    if(m.type==="diskSelected")scan(m.path);
    if(m.type==="diskStart"){
      last=null;activeDrive=m.path;scanning(true);$("#diskResults").hidden=true;
      document.querySelectorAll("#volumes button").forEach(b=>b.classList.toggle("active",b.dataset.drive===m.path));
      status("Сканирование · "+m.path);
    }
    if(m.type==="diskProgress"){
      const p=m.progress;status([number(p.files)+" файлов",bytes(p.bytes),p.path].filter(Boolean).join(" · "));
    }
    if(m.type==="diskReady"||m.type==="diskEdited"){
      summary=m.type==="diskReady"?m:{...summary,...m};
      scanning(false);
      status(bytes(m.bytes)+" · Файлов "+number(m.files)+" · Папок "+number(m.folders)+" · "+summary.seconds.toFixed(1)+" с · Пропущено "+number(summary.skipped));
      if(m.type==="diskReady")open(0,"tree");
      else {
        if(copyEdit)post({type:"copyPage",page:copyPage});
        else clearCopies();
        copyEdit=false;query(page);post({type:"diskVolumes"});
      }
    }
    if(m.type==="diskEnd"){scanning(false);status(m.message);}
    if(m.type==="diskResult"&&summary&&!busy)render(m.result);
  });
})();
