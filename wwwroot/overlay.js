// «Мониторинг», «В играх»: the settings of the readings over a game. Every change is applied and saved at once.
(()=>{
  const names={19:"Pause",33:"Page Up",34:"Page Down",35:"End",36:"Home",45:"Insert",46:"Delete",145:"Scroll Lock",192:"`"};
  for(let i=0;i<24;i++)names[112+i]="F"+(i+1);
  for(let i=0;i<10;i++)names[96+i]="Num "+i;
  const letter=code=>code>=48&&code<=57||code>=65&&code<=90;
  const nameOf=key=>[...[[2,"Ctrl"],[1,"Alt"],[4,"Shift"]].filter(([bit])=>key>>16&bit).map(m=>m[1]),letter(key&0xFFFF)?String.fromCharCode(key&0xFFFF):names[key&0xFFFF]||"клавиша "+(key&0xFFFF)].join(" + ");
  const keyButton=$("#overlayKey"),corners=[...$("#overlayCorner").children],size=$("#overlaySize"),shade=$("#overlayShade"),every=$("#overlayEvery");
  const host=$("#overlayRows"),picture=$("#overlayPicture"),standardButton=$("#overlayStandard");
  const kinds={threads:"Загрузка потоков процессора",graph:"График времени кадров",gap:"Пустая строка"},MOST=30;
  const node=(tag,text,cls)=>{const n=document.createElement(tag);n.textContent=text||"";if(cls)n.className=cls;return n};
  let own,asking=false,sent=0,standard=[],hardware={},choice,before; // `before`: the rows to go back to, right after the standard ones were taken
  function show(){
    const on=$("#overlayOn");
    on.classList.toggle("on",own.on);on.setAttribute("aria-checked",String(own.on));
    keyButton.textContent=asking?"Нажмите клавиши… Esc — отмена":nameOf(own.key);
    corners.forEach((b,i)=>{b.classList.toggle("on",i===own.corner);b.setAttribute("aria-pressed",String(i===own.corner))});
    for(const [range,value] of [[size,own.size],[shade,own.shade],[every,own.every]]){
      range.value=value;range.style.setProperty("--p",(value-range.min)/(range.max-range.min)*100+"%");
      range.nextElementSibling.textContent=range===every?(value/1000).toLocaleString("ru")+" сек":value+" %";
    }
  }
  // The answer to the second message brings the new picture.
  const change=part=>{Object.assign(own,part);show();sent=Date.now();post({type:"overlay",settings:own});post({type:"monitor",view:"В играх"})};
  // ---------- the constructor ----------
  const rowOf=(kind,name="",cells=["","",""])=>({cells,color:"#ffffff",kind,name,on:true}); // in the order Pulse sends them: the texts are compared
  // The lines on the page are the order of the rows.
  function save(undo){
    before=undo;
    standardButton.textContent=undo?"Отменить":"Вернуть исходный вид";
    change({rows:[...host.children].map(line=>line.row)});
  }
  // «{cpu}» and «{card}» are the names of the hardware: the page shows them as they are in the game.
  const spoken=name=>hardware[name]||name,written=text=>Object.keys(hardware).find(key=>hardware[key]===text)||text;
  function lineOf(row){
    const line=node("div","","overlayRow"),grip=node("button","⠿","grip"),eye=node("button","","switch"),drop=node("button","×","drop");
    const title=kinds[row.kind]?node("b",kinds[row.kind]):node("input","","inp");
    line.row=row;
    grip.title="Перетащите строку или нажмите стрелку вверх или вниз";grip.setAttribute("aria-label","Передвинуть строку");
    drop.title="Убрать строку";drop.setAttribute("aria-label","Убрать строку");
    const seen=()=>{line.classList.toggle("off",!row.on);eye.classList.toggle("on",row.on);eye.setAttribute("aria-checked",String(row.on))};
    eye.setAttribute("role","switch");eye.setAttribute("aria-label","Показывать строку");seen();
    eye.onclick=()=>{row.on=!row.on;seen();save()};
    drop.onclick=()=>{line.remove();save()};
    grip.onkeydown=e=>{
      const up=e.key==="ArrowUp",other=up?line.previousElementSibling:e.key==="ArrowDown"?line.nextElementSibling:null;
      if(!other)return;
      e.preventDefault();
      if(up)other.before(line);else other.after(line);
      grip.focus();save();
    };
    grip.onpointerdown=e=>{
      e.preventDefault();line.classList.add("moved");
      const move=e=>{
        const next=[...host.children].find(other=>{const box=other.getBoundingClientRect();return e.clientY<box.top+box.height/2})||null;
        if(next!==line&&next!==line.nextElementSibling)host.insertBefore(line,next);
      };
      const end=()=>{
        document.removeEventListener("pointermove",move);
        for(const type of ["pointerup","pointercancel"])document.removeEventListener(type,end);
        line.classList.remove("moved");save();
      };
      document.addEventListener("pointermove",move);
      for(const type of ["pointerup","pointercancel"])document.addEventListener(type,end);
    };
    line.append(grip,title);
    if(row.kind!=="gap"){
      const color=node("input");
      color.type="color";color.value=row.color;color.title="Цвет строки";color.setAttribute("aria-label","Цвет строки");
      color.onchange=()=>{row.color=color.value;save()};
      line.append(color);
    }
    line.append(eye,drop);
    if(title.tagName==="INPUT"){
      title.value=spoken(row.name);title.maxLength=24;title.placeholder="Без названия";title.setAttribute("aria-label","Название строки");
      title.onchange=()=>{row.name=written(title.value.trim());save()};
      const cells=node("div","","overlayCells");
      ["Слева","В центре","Справа"].forEach((place,i)=>{
        const select=choice.cloneNode(true);
        select.value=row.cells[i];select.title=place;select.setAttribute("aria-label",place);
        select.onchange=()=>{row.cells[i]=select.value;save()};
        cells.append(select);
      });
      line.append(cells);
    }
    return line;
  }
  const draw=rows=>host.replaceChildren(...rows.map(lineOf));
  standardButton.onclick=()=>{const now=own.rows,back=before;draw(back||structuredClone(standard));save(back?undefined:now)};
  $("#overlayAdd").onclick=e=>{
    const kind=e.target.dataset.kind;
    if(!kind)return;
    if(host.children.length>=MOST)return toast("Больше "+MOST+" строк добавить нельзя",true);
    const line=lineOf(rowOf(kind));
    host.append(line);save();
    (line.querySelector("input")||line.querySelector("button")).focus();
  };
  // ---------- the rest ----------
  $("#overlayOn").onclick=()=>change({on:!own.on});
  corners.forEach((b,i)=>b.onclick=()=>change({corner:i}));
  for(const [range,name] of [[size,"size"],[shade,"shade"],[every,"every"]]){
    range.oninput=()=>{own[name]=+range.value;sent=Date.now();show()};
    range.onchange=()=>change({[name]:+range.value});
  }
  keyButton.onclick=()=>{asking=!asking;show()};
  keyButton.onblur=()=>{asking=false;show()};
  keyButton.onkeydown=e=>{
    if(!asking)return;
    e.preventDefault();e.stopPropagation();
    if(e.key==="Escape"){asking=false;show();return}
    if(["Control","Alt","Shift","Meta"].includes(e.key))return; // the rest of the combination is still to come
    const held=e.ctrlKey*2|e.altKey*1|e.shiftKey*4,code=e.keyCode;
    if(!letter(code)&&!names[code])return toast("Эту клавишу выбрать нельзя",true);
    if((letter(code)||code===192)&&!(held&3))return toast("Добавьте Ctrl или Alt: одна буква нужна самой игре",true);
    asking=false;change({key:held<<16|code});
  };
  window.showOverlay=({settings,status,standard:usual,items,names:called,picture:image})=>{
    const known=JSON.stringify([own?.rows,hardware]);
    if(!choice){
      choice=node("select");choice.append(new Option("— пусто —",""));
      for(const [id,group,title] of items){
        let part=[...choice.children].find(g=>g.label===group&&g.tagName==="OPTGROUP");
        if(!part){part=node("optgroup");part.label=group;choice.append(part)}
        part.append(new Option(title,id));
      }
      standardButton.textContent="Вернуть исходный вид";
    }
    standard=usual;hardware=called||hardware;
    if(!own||Date.now()-sent>3000&&!asking){own=settings;show()} // an answer on its way may still have the old values
    if(JSON.stringify([own.rows,hardware])!==known&&!host.contains(document.activeElement)||!host.children.length)draw(own.rows);
    if(image!=null){ // null: the sensors are being read, the last picture stays
      picture.hidden=!image;
      if(image)picture.src=image;
      picture.nextElementSibling.textContent=image?"":"Показывать нечего: все строки выключены";
    }
    const verdict=$("#overlayVerdict"),last=status.last,isGame=own.games?.[last]??status.isGame;
    $("#overlayStatus").textContent=!own.on?"":status.error?"Не получается: "+status.error:
      (status.hidden?"Сейчас спрятано, вернуть — "+nameOf(own.key)+" в игре. ":"")+(last&&!isGame?"На весь экран была открыта программа "+last.split("\\").pop()+". Pulse не считает её игрой, поэтому показаний поверх неё нет.":
        status.game?"Последняя игра: "+status.game+".":"Запустите игру: показания появятся через две-три секунды.");
    verdict.hidden=!own.on||!last;
    verdict.textContent=isGame?"Это не игра":"Это игра";verdict.title=last||"";
    verdict.onclick=()=>change({games:{...own.games,[last]:!isGame}});
  };
  // A plain browser shows an example.
  const example=[rowOf("values","{cpu}",["cpuClock","","cpuHeat"]),rowOf("threads"),rowOf("values","AVG/1%",["fpsAverage","fpsLow1",""]),rowOf("graph")];
  if(!window.chrome?.webview)showOverlay({standard:example,items:[["fpsAverage","Кадры","FPS средний"],["fpsLow1","Кадры","FPS: худший 1 %"],["cpuClock","Процессор","Частота P- и E-ядер"],["cpuHeat","Процессор","Температура процессора"]],names:{"{cpu}":"13700KF"},picture:null,
    settings:{on:true,key:0x2005A,corner:0,size:100,shade:50,every:500,rows:structuredClone(example)},status:{game:"Game.exe · 131 FPS",last:"C:\\Apps\\Chat.exe",isGame:false,hidden:false,error:""}});
})();
