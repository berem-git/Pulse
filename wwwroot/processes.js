// «Приложения», «Процессы»: Pulse is asked every two seconds while the tab is open. Nobody looks — nothing is read.
(()=>{
  const node=(tag,text,cls)=>{const n=document.createElement(tag);n.textContent=text||"";if(cls)n.className=cls;return n};
  const page=$("#processes"),filter=$("#processFilter"),count=$("#processCount"),order=$("#processOrder"),windows=$("#processWindows");
  const lists=[$("#processData"),$("#processSystem")],rows=new Map(),icons=new Map();
  let programs=[],timer;
  const shown=()=>!document.hidden&&$("#programs").classList.contains("on")&&!page.hidden;
  const ask=()=>{clearTimeout(timer);if(shown())post({type:"processes"})};
  const memory=b=>b<2**30?Math.round(b/2**20)+" МБ":(b/2**30).toLocaleString("ru-RU",{maximumFractionDigits:1})+" ГБ";
  const percent=v=>v==null?"—":v<.05?"0 %":v.toLocaleString("ru-RU",{maximumFractionDigits:1})+" %";
  const sorts={memory:(a,b)=>b.memory-a.memory,cpu:(a,b)=>(b.cpu||0)-(a.cpu||0)||b.memory-a.memory,name:(a,b)=>a.name.localeCompare(b.name,"ru")};
  function made(program){
    const row=node("div","","toolRow"),body=node("div"),icon=node("span","","appIcon"),title=node("b"),about=node("small"),cpu=node("span","","number"),used=node("span","","number");
    cpu.title="Процессор";used.title="Память";
    body.append(title,about);row.append(icon,body,cpu,used);
    // Without a button its place stays empty: the numbers stand in columns.
    const folder=program.path?node("button","Папка","quiet"):node("span","","quiet"),end=program.ends?node("button","Завершить","quiet end"):node("span","","quiet end");
    row.append(folder,end);
    if(program.path){
      folder.setAttribute("aria-label","Показать файл "+program.file+" в папке");
      folder.onclick=()=>post({type:"processFolder",path:program.path});
    }
    if(program.ends){
      end.setAttribute("aria-label","Завершить "+program.name);
      end.onclick=()=>post({type:"processEnd",program:rows.get(program.id).program});
    }
    return {row,icon,title,about,cpu,used};
  }
  // The rows stay where they are while the mouse or the focus is on them: a button must not move away under a click.
  function render(sorted){
    const query=filter.value.trim().toLowerCase(),here=new Set(programs.map(p=>p.id));
    for(const [id,parts] of rows)if(!here.has(id)){parts.row.remove();rows.delete(id)}
    for(const program of programs){
      let parts=rows.get(program.id);
      if(parts&&parts.program.ends!==program.ends){parts.row.remove();parts=null}
      if(!parts)rows.set(program.id,parts=made(program));
      parts.program=program;
      parts.title.textContent=program.name;
      parts.about.textContent=[program.file,program.count>1&&"процессов: "+program.count,program.service&&!program.windows&&"служба"].filter(Boolean).join(" · ");
      parts.cpu.textContent=percent(program.cpu);parts.used.textContent=memory(program.memory);
      parts.row.hidden=!(program.name+" "+program.file).toLowerCase().includes(query);
      const src=icons.get(program.path.toLowerCase());
      if(src&&!parts.icon.firstChild){const image=node("img");image.src=src;image.alt="";parts.icon.append(image)}
    }
    const by=sorts[order.querySelector(".on").dataset.order];
    lists.forEach((list,i)=>{
      const own=programs.filter(p=>p.windows===!!i).sort(by).map(p=>rows.get(p.id).row);
      if(sorted||!list.matches(":hover")&&!list.contains(document.activeElement))list.append(...own);
      else list.append(...own.filter(row=>!row.isConnected));
    });
    const sum=list=>list.reduce((n,p)=>n+p.count,0),system=programs.filter(p=>p.windows);
    count.textContent="Процессов: "+sum(programs)+" · программ: "+(programs.length-system.length);
    windows.querySelector("summary").textContent="Процессы Windows: "+sum(system);
    if(query)windows.open=true;
  }
  filter.oninput=()=>render(true);
  order.onclick=e=>{
    if(!e.target.dataset.order)return;
    for(const b of order.children){b.classList.toggle("on",b===e.target);b.setAttribute("aria-pressed",b===e.target)}
    render(true);
  };
  $('#appTabs [data-tab="processes"]').addEventListener("click",ask);
  document.addEventListener("visibilitychange",ask);
  window.chrome?.webview?.addEventListener("message",({data:m})=>{
    if(m.type==="programIcons"){
      for(const item of m.icons)if(item.src)icons.set(item.path.toLowerCase(),item.src);
      if(shown())render();
    }
    if(m.type!=="processes")return;
    if(m.error)count.textContent=m.error;
    else{programs=m.data;render()}
    clearTimeout(timer);
    timer=setTimeout(ask,programs.some(p=>p.cpu!=null)?2000:700); // the load is known from the second reading on
  });
})();
