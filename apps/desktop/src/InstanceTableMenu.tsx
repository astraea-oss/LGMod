import {useEffect,useId,useLayoutEffect,useRef,useState,type ReactNode,type RefObject} from 'react';
import {createPortal} from 'react-dom';

// Keep table menus outside the horizontal scroll area so edge rows and columns
// can use them without clipping or moving the table underneath the pointer.
export function InstanceTableMenu({label,icon,children,columns=false,buttonRef}:{label:string;icon:ReactNode;children:ReactNode;columns?:boolean;buttonRef?:RefObject<HTMLButtonElement|null>}) {
  const [open,setOpen]=useState(false),[position,setPosition]=useState({left:0,top:0});
  const localAnchor=useRef<HTMLButtonElement>(null),popup=useRef<HTMLDivElement>(null);
  const anchor=buttonRef??localAnchor;
  const id=useId();
  useLayoutEffect(()=>{
    if(!open)return;
    const rect=anchor.current!.getBoundingClientRect(),menu=popup.current!;
    setPosition({left:Math.max(8,Math.min(rect.right-menu.offsetWidth,innerWidth-menu.offsetWidth-8)),top:Math.max(8,Math.min(rect.bottom,innerHeight-menu.offsetHeight-8))});
    menu.querySelector<HTMLElement>('input,button')?.focus({preventScroll:true});
  },[open]);
  useEffect(()=>{
    if(!open)return;
    const close=()=>setOpen(false);
    const initialRect=anchor.current!.getBoundingClientRect();
    const scroll=()=>{const rect=anchor.current?.getBoundingClientRect();if(!rect||rect.left!==initialRect.left||rect.top!==initialRect.top)close();};
    const outside=(event:Event)=>{if(!popup.current?.contains(event.target as Node)&&!anchor.current?.contains(event.target as Node))close();};
    const escape=(event:KeyboardEvent)=>{if(event.key==='Escape'){event.preventDefault();close();anchor.current?.focus({preventScroll:true});}};
    document.addEventListener('pointerdown',outside);document.addEventListener('focusin',outside);document.addEventListener('keydown',escape);
    document.addEventListener('scroll',scroll,true);window.addEventListener('resize',close);window.addEventListener('blur',close);
    return()=>{document.removeEventListener('pointerdown',outside);document.removeEventListener('focusin',outside);document.removeEventListener('keydown',escape);document.removeEventListener('scroll',scroll,true);window.removeEventListener('resize',close);window.removeEventListener('blur',close);};
  },[open]);
  return <><button ref={anchor} className="button icon small ghost mc-table-menu-button" aria-label={label} aria-expanded={open} aria-controls={open?id:undefined} onClick={()=>setOpen(value=>!value)}>{icon}</button>{open&&createPortal(<div ref={popup} id={id} className={`mc-table-menu-popup${columns?' mc-column-popup':''}`} role={columns?'dialog':'group'} aria-label={label} style={position} onClick={event=>{if(!columns&&(event.target as Element).closest('button'))setOpen(false);}}>{children}</div>,document.body)}</>;
}
