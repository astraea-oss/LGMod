import {useEffect,useLayoutEffect,useRef,useState} from 'react';
import {createPortal} from 'react-dom';

type Hint={anchor:HTMLElement;text:string};
const tooltipId='lgmod-hover-hint';

/** HTML-only hints: native title tooltips create GTK/XWayland popup windows,
 * which can trigger compositor focus restoration and pointer warping. */
export function AppTooltip() {
  const [hint,setHint]=useState<Hint|null>(null);
  const [position,setPosition]=useState({left:8,top:8});
  const bubble=useRef<HTMLDivElement>(null);

  useEffect(()=>{
    let anchor:HTMLElement|null=null,dismissed:HTMLElement|null=null;
    let timer:ReturnType<typeof setTimeout>|undefined;
    const cancel=()=>{clearTimeout(timer);timer=undefined;setHint(null);};
    const hide=()=>{dismissed=anchor;cancel();};
    const candidate=(target:EventTarget|null)=>target instanceof Element?target.closest<HTMLElement>('[data-tooltip]'):null;
    const show=(next:HTMLElement|null)=>{
      if(next===anchor)return;
      cancel();anchor=next;
      if(next!==dismissed)dismissed=null;
      const text=next?.dataset.tooltip?.trim();
      if(!next||!text||next===dismissed)return;
      timer=setTimeout(()=>{if(next.isConnected)setHint({anchor:next,text});},400);
    };
    const over=(event:Event)=>show(candidate(event.target));
    const out=(event:PointerEvent)=>{
      if(candidate(event.relatedTarget)!==anchor)show(candidate(event.relatedTarget));
    };
    const focusOut=(event:FocusEvent)=>show(candidate(event.relatedTarget));
    const key=(event:KeyboardEvent)=>{if(event.key==='Escape')hide();};
    document.addEventListener('pointerover',over,true);
    document.addEventListener('pointermove',over,true);
    document.addEventListener('pointerout',out,true);
    document.addEventListener('focusin',over,true);
    document.addEventListener('focusout',focusOut,true);
    document.addEventListener('pointerdown',hide,true);
    document.addEventListener('keydown',key,true);
    document.addEventListener('scroll',hide,true);
    window.addEventListener('resize',hide);
    window.addEventListener('blur',hide);
    return()=>{
      clearTimeout(timer);
      document.removeEventListener('pointerover',over,true);
      document.removeEventListener('pointermove',over,true);
      document.removeEventListener('pointerout',out,true);
      document.removeEventListener('focusin',over,true);
      document.removeEventListener('focusout',focusOut,true);
      document.removeEventListener('pointerdown',hide,true);
      document.removeEventListener('keydown',key,true);
      document.removeEventListener('scroll',hide,true);
      window.removeEventListener('resize',hide);
      window.removeEventListener('blur',hide);
    };
  },[]);

  useLayoutEffect(()=>{
    if(!hint||!bubble.current)return;
    const rect=hint.anchor.getBoundingClientRect(),size=bubble.current.getBoundingClientRect();
    setPosition({left:Math.max(8,Math.min(rect.left,window.innerWidth-size.width-8)),top:rect.bottom+8+size.height>window.innerHeight?Math.max(8,rect.top-size.height-8):rect.bottom+8});
    const descriptions=new Set((hint.anchor.getAttribute('aria-describedby')||'').split(/\s+/).filter(Boolean));
    descriptions.add(tooltipId);hint.anchor.setAttribute('aria-describedby',[...descriptions].join(' '));
    return()=>{
      const remaining=(hint.anchor.getAttribute('aria-describedby')||'').split(/\s+/).filter(value=>value&&value!==tooltipId);
      if(remaining.length)hint.anchor.setAttribute('aria-describedby',remaining.join(' '));
      else hint.anchor.removeAttribute('aria-describedby');
    };
  },[hint]);

  return hint?createPortal(<div ref={bubble} id={tooltipId} role="tooltip" className="app-tooltip" style={position}>{hint.text}</div>,document.body):null;
}
