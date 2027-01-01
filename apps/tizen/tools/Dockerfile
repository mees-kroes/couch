FROM eclipse-temurin:17.0.14_7-jdk-jammy@sha256:23f74f7840a6948f9da3870876f475c4febeb365757891a6a9ebda38a42cf53f

ARG TIZEN_BASE_URL=https://download.tizen.org/sdk/tizenstudio/official/binary
ARG CERTGEN_ZIP=certificate-generator_0.1.6_ubuntu-64.zip
ARG CERTGEN_SHA256=f7daac0c05abe9551b184ad9089f4de6eb92abd246a2d40dafa3e836d7f1fa44
ARG SDB_ZIP=sdb_4.2.36_ubuntu-64.zip
ARG SDB_SHA256=addf825e1a886a9f220cb3d287e74438cae0ffafe5821b9baca9d4f6c7de5124
ARG CLI_ZIP=new-common-cli_2.5.107_ubuntu-64.zip
ARG CLI_SHA256=cbb1c80060a5bbec735f35376789195f8e4b04b3745f9ed6251c343415d34ddc

WORKDIR /opt/tizen

RUN set -eu; \
    mkdir -p /tmp/dl /opt/tizen/bin /opt/tizen/lib; \
    curl -fsSL -o "/tmp/dl/${CERTGEN_ZIP}" "${TIZEN_BASE_URL}/${CERTGEN_ZIP}"; \
    echo "${CERTGEN_SHA256}  /tmp/dl/${CERTGEN_ZIP}" | sha256sum -c -; \
    curl -fsSL -o "/tmp/dl/${SDB_ZIP}" "${TIZEN_BASE_URL}/${SDB_ZIP}"; \
    echo "${SDB_SHA256}  /tmp/dl/${SDB_ZIP}" | sha256sum -c -; \
    curl -fsSL -o "/tmp/dl/${CLI_ZIP}" "${TIZEN_BASE_URL}/${CLI_ZIP}"; \
    echo "${CLI_SHA256}  /tmp/dl/${CLI_ZIP}" | sha256sum -c -; \
    cd /tmp/dl; \
    jar xf "${CERTGEN_ZIP}" data/tools/certificate-generator; \
    mv data/tools/certificate-generator /opt/tizen/certificate-generator; \
    jar xf "${SDB_ZIP}" data/tools/sdb; \
    mv data/tools/sdb /opt/tizen/bin/sdb; \
    chmod 0755 /opt/tizen/bin/sdb; \
    jar xf "${CLI_ZIP}" data/tools/ide/lib-ncli; \
    mv data/tools/ide/lib-ncli /opt/tizen/lib-ncli; \
    rm -rf /tmp/dl; \
    /opt/tizen/bin/sdb version

COPY log4j2.xml /opt/tizen/log4j2.xml
COPY CouchSigner.java /opt/tizen/CouchSigner.java
COPY build-wgt.sh /opt/tizen/bin/build-wgt.sh
COPY install-wgt.sh /opt/tizen/bin/install-wgt.sh

RUN set -eu; \
    chmod 0755 /opt/tizen/bin/build-wgt.sh /opt/tizen/bin/install-wgt.sh; \
    CP="$(find /opt/tizen/lib-ncli -name '*.jar' | tr '\n' ':')"; \
    javac -cp "$CP" -d /opt/tizen/lib /opt/tizen/CouchSigner.java; \
    rm -f /opt/tizen/CouchSigner.java

ENV PATH="/opt/tizen/bin:${PATH}"
