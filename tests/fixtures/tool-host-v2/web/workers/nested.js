const inner = new Worker('double.js');
inner.onmessage = ({data}) => postMessage(data);
onmessage = ({data}) => inner.postMessage(data);
