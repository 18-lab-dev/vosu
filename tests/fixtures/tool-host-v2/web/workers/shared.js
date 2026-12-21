onconnect = ({ports: [port]}) => { port.onmessage = ({data}) => port.postMessage(data * 3); };
