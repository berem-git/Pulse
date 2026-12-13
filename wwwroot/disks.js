(() => {
  let folder=0, mode="tree", extension=null, page=0, busy=false, debounce, last, activeDrive;
  const colors=["#9656dc","#4076c6","#168697","#c05d88","#5557ba","#277f67","#b67036","#7154b1"];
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
  const status=text=>$("#diskStatus").textContent=text;
  function scanning(on) {
    busy=on;
    $("#diskStop").hidden=!on;
    $("#diskFolder").disabled=on;
    document.querySelectorAll("#volumes button").forEach(b=>b.disabled=on);
  }
  function query(p=0) {
    clearTimeout(debounce);
    if (busy) return;
    post({type:"diskQuery",folder,mode,extension,page:p,sort:$("#diskSort").value,text:$("#diskSearch").value.trim()});
  }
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
  const color=item=>colors[(Math.abs(item.id)+item.name.charCodeAt(0))%colors.length];
  function map(result) {
    const host=$("#diskMap");
    host.replaceChildren();
    if(!result.total){host.hidden=true;return;}
    host.hidden=false;
    const tiles=result.tiles.filter(t=>t.bytes>0);
    const rest=result.total-tiles.reduce((sum,t)=>sum+t.bytes,0);
    if(rest>0) tiles.push({id:-2,name:"Остальные",bytes:rest});
    const width=host.clientWidth,height=host.clientHeight;
    if(!width||!height) return;
    // Recursively divide along the longer side, balancing the summed file sizes.
    function split(items,x,y,w,h,total) {
      if(items.length===1) {
        const t=items[0], base=t.id===-2?"#424457":color(t);
        const b=button("",()=>t.id===-2?$("#diskRows").scrollIntoView({block:"nearest"}):select(t),
          (t.path||t.name)+" · "+bytes(t.bytes));
        Object.assign(b.style,{left:x+"px",top:y+"px",width:w+"px",height:h+"px",background:"linear-gradient(145deg,"+base+","+base+"a8)"});
        if(w>50 && h>22) {
          const name=document.createElement("b");name.textContent=t.name;b.append(name);
          if(h>46){ const value=document.createElement("span");value.textContent=bytes(t.bytes);b.append(value); }
        }
        host.append(b); return;
      }
      let sum=items[0].bytes,k=1;
      while(k<items.length-1 && Math.abs(sum+items[k].bytes-total/2)<Math.abs(sum-total/2)) sum+=items[k++].bytes;
      const f=sum/total, horiz=w>=h;
      split(items.slice(0,k),x,y,horiz?w*f:w,horiz?h:h*f,sum);
      split(items.slice(k),x+(horiz?w*f:0),y+(horiz?0:h*f),horiz?w*(1-f):w,horiz?h:h*(1-f),total-sum);
    }
    split(tiles,0,0,width,height,result.total);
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
    map(r);
    $("#diskCount").textContent=number(r.count)+" объектов · "+bytes(r.total);
    const host=$("#diskRows");
    host.innerHTML='<div class="diskRow"><span>Название</span><span>Доля</span><span>Файлов</span><span>Размер</span><span></span></div>';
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
      row.append(name,bar,count,size);
      if(t.id>=0)row.append(button("↗",()=>post({type:"diskShow",id:t.id}),"Показать в Проводнике"));
      host.append(row);
    }
    $("#diskPages").hidden=r.pages<=1;
    $("#diskPages span").textContent=(page+1)+" / "+r.pages;
    $("#diskPrev").disabled=page===0;$("#diskNext").disabled=page+1===r.pages;
  }
  new ResizeObserver(()=>{if(last) map(last)}).observe($("#diskMap"));
  $('nav [data-page="disks"]').addEventListener("click",()=>post({type:"diskVolumes"}));
  $("#diskStop").onclick=()=>post({type:"diskStop"});
  $("#diskFolder").onclick=()=>post({type:"diskScan",drive:null});
  $("#diskSort").onchange=()=>query();
  $("#diskSearch").oninput=()=>{clearTimeout(debounce);debounce=setTimeout(()=>query(),220)};
  $("#diskPrev").onclick=()=>query(page-1);
  $("#diskNext").onclick=()=>query(page+1);
  document.querySelectorAll("[data-disk]").forEach(b=>b.onclick=()=>open(folder,b.dataset.disk));
  window.chrome?.webview?.addEventListener("message",({data:m})=>{
    if(m.type==="volumes"){
      const host=$("#volumes");host.replaceChildren();
      for(const drive of m.drives){
        const b=button("",()=>post({type:"diskScan",drive:drive.path}),"Сканировать "+drive.path+" · Всего "+bytes(drive.size));
        b.className="card";b.disabled=busy;b.dataset.drive=drive.path;
        b.classList.toggle("active",drive.path===activeDrive);
        b.innerHTML="<strong></strong><i><em></em></i><small></small>";
        b.querySelector("strong").textContent=drive.path.slice(0,2);
        b.querySelector("em").style.width=(100-100*drive.free/drive.size)+"%";
        b.querySelector("small").textContent=bytes(drive.free)+" своб.";
        host.append(b);
      }
    }
    if(m.type==="diskStart"){
      last=null;activeDrive=m.path;scanning(true);$("#diskResults").hidden=true;
      document.querySelectorAll("#volumes button").forEach(b=>b.classList.toggle("active",b.dataset.drive===m.path));
      status("Сканирование · "+m.path);
    }
    if(m.type==="diskProgress"){
      const p=m.progress;status(number(p.files)+" файлов · "+bytes(p.bytes)+" · "+p.path);
    }
    if(m.type==="diskReady"){
      scanning(false);
      status(bytes(m.bytes)+" · Файлов "+number(m.files)+" · Папок "+number(m.folders)+" · "+m.seconds.toFixed(1)+" с · Пропущено "+number(m.skipped));
      open(0,"tree");
    }
    if(m.type==="diskEnd"){scanning(false);status(m.message);}
    if(m.type==="diskResult")render(m.result);
  });
})();
