import { instanceOwner, type MinecraftInstance } from './minecraft.ts';
import icon from './assets/minecraft/java-icon.png';
import landscape from './assets/minecraft/landscape.png';

export function MinecraftCover() {
  return <img className="mc-cover" src={icon} alt="" />;
}

export function MinecraftLandscape() {
  return <img className="mc-landscape" src={landscape} alt="" />;
}

/** Says at a glance who owns an instance's files. */
export function OriginBadge({instance}: {instance: MinecraftInstance}) {
  const native = instance.origin === "native";
  return <span className={`mc-origin ${instance.origin}`} data-tooltip={native ? "Created and stored by LGMod" : `Used in place; its files belong to ${instanceOwner(instance)}`}>{native ? "Native" : instanceOwner(instance)}</span>;
}
