"use strict"
const el = id => document.getElementById(id)
const video = el("video")
const analysis = document.createElement("canvas")
analysis.width = 80
analysis.height = 60
const work = analysis.getContext("2d", { willReadFrequently: true })
const capture = document.createElement("canvas")
const queue = new Map()
const sectors = new Set()
const presets = {
  small: ["Снимите 2–3 круга на разных высотах. Держите объект в центре кадра.", 40],
  large: ["Снимайте крупные стороны по участкам и оставляйте общие детали в соседних кадрах.", 60],
  detail: ["Сначала снимите объект целиком, затем сделайте несколько проходов вблизи.", 75],
  free: ["Меняйте угол постепенно. Следующий кадр должен захватывать часть предыдущего.", 32],
  levels: ["Снимите круг на среднем уровне, затем пройдите выше и ниже.", 60],
}
let db, stream, sending = false, auto = false, busy = false
let saved = {}, rejected = 0, finished = false, lastPixels, lastTime = 0
let initialYaw, yaw, retries = 0
let rendered = ""

function status(message) { el("feedback").textContent = message }
function mode() { return el("mode").value }
function refreshGuide() { el("guide").textContent = presets[mode()][0] }
function update() {
  const sent = Object.keys(saved).length
  el("counts").textContent = `На ПК: ${sent} · В очереди: ${queue.size} · Пропущено: ${rejected}. Ориентир: ${presets[mode()][1]} кадров.`
  el("finish").disabled = sent < 12 || queue.size > 0 || sending || finished
  el("finish").hidden = finished
  el("resume").hidden = !finished
  el("shot").disabled = !stream || busy || finished
  el("auto").disabled = !stream || finished
  el("auto").setAttribute("aria-pressed", String(auto))
  el("auto").textContent = auto ? "Пауза автосъёмки" : "Автосъёмка"
  for (let i = 0; i < 12; i++) el("angles").children[i].classList.toggle("hit", sectors.has(i))
}
function renderPhotos() {
  const thumbs = el("thumbs")
  const ids = Object.keys(saved).sort().slice(-8).reverse()
  const signature = ids.join("/") + String(finished)
  if (signature === rendered) return
  rendered = signature
  thumbs.replaceChildren()
  for (const id of ids) {
    const cell = document.createElement("div")
    const image = document.createElement("img")
    image.loading = "lazy"
    image.alt = "Переданный кадр"
    image.src = "thumb/" + id
    const del = document.createElement("button")
    del.textContent = "Удалить"
    del.disabled = finished
    del.addEventListener("click", async () => {
      try { setState(await request("frame/" + id, { method: "DELETE" })) }
      catch (err) { status(err.message) }
    })
    cell.append(image, del)
    thumbs.append(cell)
  }
}
function setState(data) { saved = data.photos || {}; finished = data.finished; update(); renderPhotos() }
async function request(path, options) {
  const controller = new AbortController()
  const timeout = setTimeout(() => controller.abort(), 30000)
  try {
    const response = await fetch(path, { ...options, cache: "no-store", signal: controller.signal })
    const data = await response.json()
    if (!response.ok) throw Object.assign(new Error(data.message || "Компьютер не принял запрос"), { permanent: response.status === 422 })
    return data
  } finally { clearTimeout(timeout) }
}
async function connect() {
  try {
    setState(await request("status"))
    el("network").textContent = "Компьютер подключён"
    flush()
  } catch { el("network").textContent = "Соединение прервано. Повторное подключение…" }
}
function openQueue() {
  return new Promise(resolve => {
    if (!window.indexedDB) return resolve()
    const open = indexedDB.open("thod3d-scan", 1)
    open.onupgradeneeded = () => open.result.createObjectStore("frames", { keyPath: "key" })
    open.onerror = () => resolve()
    open.onsuccess = () => {
      db = open.result
      const query = db.transaction("frames").objectStore("frames").getAll()
      query.onerror = () => resolve()
      query.onsuccess = () => {
        for (const row of query.result) if (row.session === location.pathname) queue.set(row.id, row)
        resolve()
      }
    }
  })
}
function persist(row, remove = false) {
  if (!db) return Promise.resolve()
  return new Promise(resolve => {
    const tx = db.transaction("frames", "readwrite")
    const store = tx.objectStore("frames")
    if (remove) store.delete(row.key); else store.put(row)
    tx.oncomplete = tx.onabort = tx.onerror = () => resolve()
  })
}
async function store(blob) {
  if (queue.size >= 26) return status("Очередь заполнена. Дождитесь передачи кадров.")
  const nonce = Array.from(crypto.getRandomValues(new Uint8Array(6)), b => b.toString(16).padStart(2, "0")).join("")
  const id = Date.now().toString(36) + "-" + nonce
  const row = { id, key: location.pathname + id, session: location.pathname, blob, mode: mode() }
  queue.set(id, row)
  await persist(row)
  update()
  flush()
}
async function flush() {
  if (sending || finished || !queue.size) return
  sending = true
  update()
  try {
    for (const [id, row] of queue) {
      try {
        const headers = { "Content-Type": row.blob.type, "X-Scan-Mode": row.mode }
        if (crypto.subtle) {
          const digest = await crypto.subtle.digest("SHA-256", await row.blob.arrayBuffer())
          headers["X-Photo-Sha256"] = Array.from(new Uint8Array(digest), b => b.toString(16).padStart(2, "0")).join("")
        }
        const photo = await request("frame/" + id, { method: "POST", headers, body: row.blob })
        saved[photo.id] = photo
        retries = 0
      } catch (err) {
        if (!err.permanent) {
          retries++
          status("Передача приостановлена. Кадры останутся в очереди до восстановления связи.")
          setTimeout(flush, Math.min(12000, 1000 * 2 ** Math.min(retries, 4)))
          break
        }
        rejected++
        status(err.message)
      }
      queue.delete(id)
      await persist(row, true)
      update()
      renderPhotos()
    }
  } finally { sending = false; update() }
}
function orientation(event) {
  if (Number.isFinite(event.alpha)) {
    initialYaw ??= event.alpha
    yaw = ((event.alpha - initialYaw) % 360 + 360) % 360
    el("angle-note").textContent = "Ракурсы по ориентации телефона. Это приблизительная оценка, зависящая от положения телефона."
  }
}
async function camera() {
  try {
    if (typeof DeviceOrientationEvent !== "undefined" && typeof DeviceOrientationEvent.requestPermission === "function") {
      DeviceOrientationEvent.requestPermission().catch(() => {})
    }
    const width = +el("quality").value
    stream = await navigator.mediaDevices.getUserMedia({ audio: false, video: { facingMode: "environment", width: { ideal: width } } })
    video.srcObject = stream
    video.hidden = false
    await video.play()
    const settings = stream.getVideoTracks()[0].getSettings()
    el("camera-note").textContent = `${settings.width || video.videoWidth} × ${settings.height || video.videoHeight} · Задняя камера`
    el("enable").hidden = true
    update()
  } catch (err) { status("Камера недоступна. Можно снимать системной камерой или выбрать фото. " + err.message) }
}
function measure() {
  work.drawImage(video, 0, 0, 80, 60)
  const rgba = work.getImageData(0, 0, 80, 60).data
  const pixels = new Float32Array(4800)
  let brightness = 0, change = 0, sharp = 0
  for (let i = 0; i < pixels.length; i++) {
    const k = i * 4
    const y = 0.21 * rgba[k] + 0.72 * rgba[k + 1] + 0.07 * rgba[k + 2]
    pixels[i] = y
    brightness += y
    if (lastPixels) change += Math.abs(y - lastPixels[i])
  }
  for (let y = 1; y < 59; y++) for (let x = 1; x < 79; x++) {
    const i = y * 80 + x
    sharp += (pixels[i] * 4 - pixels[i - 1] - pixels[i + 1] - pixels[i - 80] - pixels[i + 80]) ** 2
  }
  return { pixels, brightness: brightness / 4800, change: change / 4800, sharp: sharp / 4524 }
}
async function shoot(automatic) {
  if (busy || !stream || finished || video.readyState < 2 || queue.size >= 26) return
  const result = measure()
  const feedback = result.brightness < 32 ? "Добавьте рассеянный свет."
    : result.sharp < 42 ? "Кадр размыт. Остановите телефон на секунду."
    : lastPixels && result.change < 3.3 ? "Сместите телефон к следующему ракурсу."
    : lastPixels && result.change > 38 ? "Поверните медленнее и оставьте часть прошлого ракурса."
    : null
  if (automatic && feedback) {
    status(feedback)
    return
  }
  busy = true
  update()
  try {
    lastPixels = result.pixels
    lastTime = performance.now()
    if (Number.isFinite(yaw)) sectors.add(Math.floor(yaw / 30))
    const size = Math.min(1, +el("quality").value / Math.max(video.videoWidth, video.videoHeight))
    capture.width = Math.round(video.videoWidth * size)
    capture.height = Math.round(video.videoHeight * size)
    capture.getContext("2d").drawImage(video, 0, 0, capture.width, capture.height)
    const blob = await new Promise(resolve => capture.toBlob(resolve, "image/jpeg", 0.94))
    if (blob) { await store(blob); status(feedback || "Кадр принят. Переместитесь немного в сторону.") }
  } finally { busy = false; update() }
}
async function addFiles(files) {
  for (const file of files) {
    if (file.size > 16 * 1024 * 1024 || !["image/jpeg", "image/png"].includes(file.type)) {
      rejected++
      status("Добавляйте JPEG или PNG размером до 16 МиБ.")
      continue
    }
    await store(file)
  }
  update()
}
const autoAvailable = typeof navigator.mediaDevices?.getUserMedia === "function"
if (!autoAvailable) {
  el("enable").hidden = true
  el("camera-note").textContent = "Для автосъёмки с видеопотоком нужно доверенное HTTPS-подключение. Здесь доступна ручная съёмка системной камерой."
}
const canvas = document.createElement("canvas")
const gl = canvas.getContext("webgl2")
el("capabilities").textContent = [
  /iPhone|iPad|iPod/.test(navigator.userAgent) ? "iPhone / iPad" : /Android/.test(navigator.userAgent) ? "Android" : navigator.platform,
  autoAvailable ? "Доступен запрос камеры" : "Ручная съёмка",
  gl ? "WebGL 2" : "WebGL 2 недоступен",
  navigator.gpu ? "WebGPU доступен" : "WebGPU недоступен",
  navigator.xr ? "WebXR доступен" : "WebXR недоступен",
  "Реконструкция по фотографиям",
].join(" · ")
for (let i = 0; i < 12; i++) el("angles").append(document.createElement("span"))
el("mode").onchange = () => { refreshGuide(); update() }
el("enable").onclick = camera
el("auto").onclick = () => { auto = !auto; update(); status(auto ? "Медленно двигайтесь вокруг объекта." : "Автосъёмка на паузе.") }
el("shot").onclick = () => shoot(false)
for (const id of ["photos", "gallery"]) el(id).onchange = async event => { await addFiles(event.target.files); event.target.value = "" }
el("finish").onclick = async () => {
  try {
    setState(await request("finish", { method: "POST" }))
    stream?.getTracks().forEach(track => track.stop())
    stream = undefined
    video.hidden = true
    el("enable").hidden = !autoAvailable
    auto = false
    update()
    status("Кадры на компьютере. Можно начать реконструкцию в редакторе.")
  }
  catch (err) { status(err.message) }
}
el("resume").onclick = async () => {
  try { setState(await request("resume", { method: "POST" })); status("Можно снимать дальше.") }
  catch (err) { status(err.message) }
}
window.addEventListener("deviceorientation", orientation)
window.addEventListener("online", connect)
setInterval(() => { if (auto && performance.now() - lastTime > 850) shoot(true) }, 400)
setInterval(connect, 8000)
refreshGuide()
openQueue().then(connect)
