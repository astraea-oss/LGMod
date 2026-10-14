# Synthetic archive fixtures

`redmod.7z` contains only LGMod-authored test text and JSON. `traversal.7z`
contains the same text with an unsafe `../mods` prefix. Both were generated
with libarchive's `bsdtar --format=7zip`; neither contains downloaded game/mod
content. They exercise preview and streamed extraction without restoring paths,
links, permissions or special files through libarchive.
