FROM gcr.io/oss-fuzz-base/base-builder-rust

COPY . $SRC/tokenix
WORKDIR $SRC/tokenix
COPY .clusterfuzzlite/build.sh $SRC/build.sh

# O compile do ClusterFuzzLite instala libFuzzingEngine.a em /usr/lib e escreve em
# $OUT, entao precisa rodar como root; com `USER app` o build falha com
# "cp: cannot create regular file '/usr/lib/libFuzzingEngine.a': Permission denied".
# Imagem efemera, so de build/fuzz, nunca publicada: DS-0002 aceito aqui.
# O USER root explicito (a base-builder ja roda como root, entao nada muda no
# build) da ao Trivy uma linha onde o ignore inline se prende: sem nenhum USER o
# DS-0002 nao tem linha de origem e o comentario era ignorado.
# trivy:ignore:DS-0002
USER root
