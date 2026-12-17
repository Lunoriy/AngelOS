console.log('b3p3 external ready');

function bump() {
  clicks.inc();
  render();
  document.getElementById('card').classList.add('clicked');
  console.log('b3p3 count ' + clicks.n);
  setTimeout(function() {
    document.getElementById('status').textContent =
      'P-384 TLS OK | ' + window.location.host + ' | ' + clicks.n;
  }, 0);
}
