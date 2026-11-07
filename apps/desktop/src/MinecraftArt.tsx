import icon from './assets/minecraft/java-icon.png';
import landscape from './assets/minecraft/landscape.png';

export function MinecraftCover() {
  return <img className="mc-cover" src={icon} alt="" />;
}

export function MinecraftLandscape() {
  return <img className="mc-landscape" src={landscape} alt="" />;
}
