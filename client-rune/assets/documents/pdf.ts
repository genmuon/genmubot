// pdf.js and the worker it parses with, as the one script only a PDF's page carries.
import * as pdfjs from "pdfjs-dist/legacy/build/pdf.mjs";
import * as pdfjsWorker from "pdfjs-dist/legacy/build/pdf.worker.mjs";

// pdf.js parses on the page's own thread when it finds its worker here; the page may not start one.
Object.assign(globalThis, { pdfjs, pdfjsWorker });
