import {offset} from './offset.js';
onmessage = ({data}) => postMessage(data + offset);
