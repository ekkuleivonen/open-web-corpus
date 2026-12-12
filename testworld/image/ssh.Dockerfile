FROM owc-world:latest
RUN apt-get update && apt-get install -y --no-install-recommends openssh-server && mkdir -p /run/sshd && rm -f /etc/ssh/ssh_host_*
