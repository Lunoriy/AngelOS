class Store {
  constructor(items) {
    this.items = items;
  }
  filtered(term) {
    if (!term) {
      return this.items;
    }
    const pattern = new RegExp(term, 'i');
    return this.items.filter(item => pattern.test(item));
  }
  countLabel() {
    return `${this.items.length} items loaded`;
  }
  static titleFor(data) {
    return `Fetched: ${data.title}`;
  }
}

class View {
  constructor(store) {
    this.store = store;
    this.list = document.getElementById('list');
    this.needle = document.getElementById('needle');
    this.details = document.getElementById('details');
    this.status = document.getElementById('status');
  }
  render(term) {
    const items = this.store.filtered(term);
    this.list.innerHTML = '';
    items.forEach((item, index) => {
      const li = document.createElement('li');
      li.className = 'item';
      li.textContent = `${index + 1}. ${item}`;
      this.list.appendChild(li);
    });
    this.status.textContent = `${this.store.countLabel()} | showing ${items.length}`;
    this.status.className = items.length > 0 ? 'ok' : '';
    this.details.textContent = term
      ? `Filter: /${term}/i matched ${items.length}`
      : 'Filter: all items';
  }
}

let app = null;

fetch('/b4_data.json')
  .then(response => response.json())
  .then(data => {
    app = new View(new Store(data.items));
    document.getElementById('headline').textContent = Store.titleFor(data);
    app.render('');
    console.log(`b4 fetch ready ${data.items.length}`);
  })
  .catch(error => {
    document.getElementById('status').textContent = `fetch error: ${error.message}`;
    console.log(`b4 fetch error ${error.message}`);
  });

const needle = document.getElementById('needle');
needle.addEventListener('input', e => {
  if (app) {
    app.render(needle.value);
  }
  console.log(`b4 input ${needle.value}`);
});
needle.addEventListener('keydown', e => {
  console.log(`b4 key ${e.key}`);
});
